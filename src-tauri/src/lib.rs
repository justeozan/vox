//! Vox — voice AI orchestration bar. Tauri backend.
//!
//! Why Tauri: the bar needs real-time desktop blur *clipped to the pill's
//! rounded corners*. window-vibrancy can round the native NSVisualEffectView
//! (radius param), which Electron cannot do without native modules — that was
//! the source of the "grey frame" overflow bug.

pub mod agents;
pub mod audio_route;
pub mod announce;
pub mod brain;
pub mod capture;
pub mod conductor;
pub mod daemons;
pub mod dictation;
pub mod dictation_text;
pub mod hotkey;
pub mod hermes;
pub mod licence;
pub mod llm;
pub mod logfile;
pub mod orca;
pub mod quick_reply;
pub mod setup;
pub mod speech;
pub mod targets;
pub mod vocab;
pub mod watch;
pub mod wave_glass;
pub mod workspace;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

pub const BAR_W: f64 = 0.0;
pub const BAR_H: f64 = 0.0;
const RECT_RADIUS: f64 = 0.0;
const PILL_RADIUS: f64 = 28.0;
/// NSPopUpMenuWindowLevel. See the setLevel call in `setup` for why not 25.
#[cfg(target_os = "macos")]
const PILL_WINDOW_LEVEL: isize = 101;

// ── Settings ─────────────────────────────────────────────────────────────────

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub model: String,
    pub language: String,
    /// How a finished agent's answer is spoken:
    /// "summary" (LLM-condensed, default) | "verbatim" (its own words) | "off".
    /// "off" is intentionally not in the UI — set it in settings.json or via
    /// VOX_AGENT_REPLY. Results are still remembered and still answerable.
    #[serde(default = "default_agent_reply")]
    pub agent_reply: String,
    /// Verbatim above this many (cleaned) characters falls back to a summary.
    /// ~14 chars/second of speech, so 420 is about half a minute.
    #[serde(default = "default_agent_reply_max")]
    pub agent_reply_max_chars: usize,
    /// "auto" (language-derived, the historical behaviour) | "kokoro" |
    /// "piper" | "qwen3" | "say".
    #[serde(default = "default_tts_engine")]
    pub tts_engine: String,
    /// Which LLM answers: "ollama" (local) | "claude-cli" / "codex-cli"
    /// (your subscription, via the CLI) | "anthropic" / "openai" (API key).
    #[serde(default = "default_provider")]
    pub provider: String,
    /// Dictation (⌥⇧Space): "llm" cleans the transcript with the brain before
    /// pasting it (Amical's formatter) | "raw" pastes Whisper's output as is.
    #[serde(default = "default_dictation_format")]
    pub dictation_format: String,
    /// Speech-to-text engine for everything (assistant and dictation):
    /// "parakeet-v3" (default; whisper-small on Intel) | "whisper-small" | "whisper-large-v3-turbo".
    #[serde(default = "default_stt_model")]
    pub stt_model: String,
    /// Dictation key — see hotkey::KEYS. Fn by default.
    #[serde(default = "default_dictation_key")]
    pub dictation_key: String,
    /// Where workspaces and agents live: "orca" (its CLI; agents open as tabs in
    /// Orca) | "conductor" (its SQLite DB; agents run headless).
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Speak Hermes Agent's replies (read from `~/.hermes/state.db`). Uses
    /// `agent_reply` for summary vs verbatim. On by default; inert when Hermes
    /// isn't installed.
    #[serde(default = "default_true")]
    pub hermes_voice: bool,
    /// Pill transparency, 0 (dark, most legible) ..= 100 (clearest glass).
    /// Drives the CSS tint and, on macOS 26+, the Liquid Glass style.
    #[serde(default = "default_glass_transparency")]
    pub glass_transparency: u8,
    /// Native background blur strength, 0 (no blur) ..= 100 (full). Independent
    /// from the tint above.
    #[serde(default = "default_glass_blur")]
    pub glass_blur: u8,
    /// Native pill background: "liquid" (Liquid Glass, macOS 26+) or "frosted"
    /// (classic frosted blur).
    #[serde(default = "default_glass_style")]
    pub glass_style: String,
    /// Dimensional voice-wave refraction style: "lensing" | "rift" | "echelon"
    /// | "tesseract" | "torsion".
    #[serde(default = "default_wave_style")]
    pub wave_style: String,
}

fn default_glass_transparency() -> u8 {
    40
}
fn default_glass_blur() -> u8 {
    100
}
/// Opacity of the native blur view for a 0..=100 blur setting.
fn blur_alpha(blur: u8) -> f64 {
    f64::from(blur.min(100)) / 100.0
}
/// Blur read from a settings object: missing (old settings.json) → default,
/// out of range → clamped to 100.
fn parse_glass_blur(v: &Value) -> u8 {
    v.get("glass_blur")
        .and_then(|v| v.as_u64())
        .map(|n| n.min(100) as u8)
        .unwrap_or_else(default_glass_blur)
}
const GLASS_STYLES: [&str; 2] = ["liquid", "frosted"];
fn default_glass_style() -> String {
    "liquid".into()
}
/// Glass style read from a settings object: missing (old settings.json) or
/// unknown → default.
fn parse_glass_style(v: &Value) -> String {
    v.get("glass_style")
        .and_then(|v| v.as_str())
        .map(|s| s.to_lowercase())
        .filter(|s| GLASS_STYLES.contains(&s.as_str()))
        .unwrap_or_else(default_glass_style)
}
fn default_wave_style() -> String {
    wave_glass::DimensionalStyle::Lensing.as_str().into()
}
fn parse_wave_style(v: &Value) -> String {
    v.get("wave_style")
        .and_then(|v| v.as_str())
        .and_then(wave_glass::DimensionalStyle::from_name)
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(default_wave_style)
}

fn default_true() -> bool {
    true
}

fn default_backend() -> String {
    "orca".into()
}
pub const BACKENDS: &[&str] = &["orca", "conductor"];

/// The backend, read straight from disk — same reasoning as `persisted_provider`:
/// workspace lookups run where no AppState is at hand, and re-reading makes a
/// settings change apply on the next turn.
pub fn persisted_backend() -> String {
    std::env::var("VOX_BACKEND")
        .ok()
        .or_else(|| {
            std::fs::read_to_string(settings_path())
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("backend").and_then(|p| p.as_str()).map(String::from))
        })
        .map(|b| b.to_lowercase())
        .filter(|b| BACKENDS.contains(&b.as_str()))
        .unwrap_or_else(default_backend)
}

/// Fastest engine by default (Parakeet, MLX → Apple Silicon only). Intel Macs
/// keep Whisper small. An `stt_model` already saved in settings.json always wins.
fn default_stt_model() -> String {
    default_stt_model_for(cfg!(target_arch = "aarch64")).into()
}

fn default_stt_model_for(apple_silicon: bool) -> &'static str {
    if apple_silicon { "parakeet-v3" } else { "whisper-small" }
}

/// The STT engine the user picked (settings.json), or the default.
pub fn persisted_stt_model() -> String {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("stt_model").and_then(|m| m.as_str()).map(String::from))
        .filter(|m| setup::STT_MODELS.iter().any(|(id, _, _)| id == m))
        .unwrap_or_else(default_stt_model)
}
fn default_dictation_key() -> String {
    "fn".into()
}

impl Default for Settings {
    /// What every per-row reset in the settings panel goes back to.
    fn default() -> Self {
        let provider = default_provider();
        Settings {
            model: brain::default_model(&provider).to_string(),
            language: "fr".into(),
            agent_reply: default_agent_reply(),
            agent_reply_max_chars: default_agent_reply_max(),
            tts_engine: default_tts_engine(),
            provider,
            dictation_format: default_dictation_format(),
            stt_model: default_stt_model(),
            dictation_key: default_dictation_key(),
            backend: default_backend(),
            hermes_voice: true,
            glass_transparency: default_glass_transparency(),
            glass_blur: default_glass_blur(),
            glass_style: default_glass_style(),
            wave_style: default_wave_style(),
        }
    }
}

fn default_dictation_format() -> String {
    "llm".into()
}
pub const DICTATION_FORMATS: &[&str] = &["llm", "raw"];

pub fn now_ms_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_provider() -> String {
    "ollama".into()
}

/// The provider, read straight from disk.
///
/// `chat_once` and friends are called from places that hold a model id but no
/// AppState (the recap, announcement summaries). Reading the small settings
/// file is cheaper than threading state through every one of them.
pub fn persisted_provider() -> String {
    std::env::var("VOX_PROVIDER")
        .ok()
        .or_else(|| {
            std::fs::read_to_string(settings_path())
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("provider").and_then(|p| p.as_str()).map(String::from))
        })
        .filter(|p| brain::PROVIDERS.contains(&p.as_str()))
        .unwrap_or_else(default_provider)
}

fn default_tts_engine() -> String {
    "auto".into()
}
pub const TTS_ENGINES: &[&str] = &["auto", "kokoro", "piper", "qwen3", "say"];

/// Collapse the user's setting into one concrete engine.
///
/// Returning `&'static str` keeps `start_tts`'s match exhaustive over literals
/// and makes an unknown value impossible downstream — the old code silently
/// fell through to Kokoro, which is exactly how a "qwen3" run could have
/// produced Kokoro audio and invalidated a whole benchmark.
pub fn resolve_engine(s: &Settings) -> &'static str {
    match s.tts_engine.as_str() {
        "kokoro" => "kokoro",
        "piper" => "piper",
        "qwen3" => "qwen3",
        "say" => "say",
        _ => lang_config(&s.language).tts_engine,
    }
}

fn default_agent_reply() -> String {
    "summary".into()
}
fn default_agent_reply_max() -> usize {
    420
}
pub const AGENT_REPLY_MODES: &[&str] = &["summary", "verbatim", "off"];

pub struct LangConfig {
    pub stt: &'static str,
    pub tts_engine: &'static str,
    pub kokoro_lang: &'static str,
    pub kokoro_voice: &'static str,
    pub piper_model: &'static str,
    pub say_voice: &'static str,
}

pub fn lang_config(lang: &str) -> LangConfig {
    match lang {
        "en" => LangConfig { stt: "en", tts_engine: "kokoro", kokoro_lang: "a", kokoro_voice: "af_heart", piper_model: "", say_voice: "Samantha" },
        _ => LangConfig { stt: "fr", tts_engine: "piper", kokoro_lang: "f", kokoro_voice: "ff_siwis", piper_model: "fr_FR-siwis-medium", say_voice: "Thomas" },
    }
}

pub fn home() -> PathBuf {
    std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/"))
}

fn settings_path() -> PathBuf {
    home().join(".vox/settings.json")
}

fn load_settings() -> Settings {
    let persisted: Value = std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    let model = std::env::var("VOX_MODEL")
        .ok()
        .or_else(|| persisted.get("model").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| "qwen2.5:3b".into());
    let language = std::env::var("VOX_LANG")
        .ok()
        .or_else(|| persisted.get("language").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| "fr".into())
        .to_lowercase();
    let agent_reply = std::env::var("VOX_AGENT_REPLY")
        .ok()
        .or_else(|| persisted.get("agent_reply").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(default_agent_reply)
        .to_lowercase();
    let agent_reply = if AGENT_REPLY_MODES.contains(&agent_reply.as_str()) {
        agent_reply
    } else {
        default_agent_reply()
    };
    let agent_reply_max_chars = persisted
        .get("agent_reply_max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(120, 2000))
        .unwrap_or_else(default_agent_reply_max);
    // VOX_TTS stops being a per-session runtime bypass and becomes a
    // launch-time SEED for the persisted setting: leaving it as a live
    // override would let a stale shell export silently beat the settings
    // picker, which is the exact class of bug the picker exists to remove.
    let tts_engine = std::env::var("VOX_TTS")
        .ok()
        .or_else(|| persisted.get("tts_engine").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(default_tts_engine)
        .to_lowercase();
    let tts_engine = if TTS_ENGINES.contains(&tts_engine.as_str()) {
        tts_engine
    } else {
        default_tts_engine()
    };
    let provider = std::env::var("VOX_PROVIDER")
        .ok()
        .or_else(|| persisted.get("provider").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(default_provider);
    let provider = if brain::PROVIDERS.contains(&provider.as_str()) {
        provider
    } else {
        default_provider()
    };
    let backend = persisted_backend();
    // Keep the two in step at LOAD time, not just when the dropdown changes:
    // VOX_PROVIDER (or a hand-edited settings.json) can set the provider
    // without touching the model, leaving "Claude (subscription)" sitting next
    // to "qwen3:8b" — a pairing that fails on every request.
    let model = if brain::model_fits(&provider, &model) {
        model
    } else {
        let d = brain::default_model(&provider).to_string();
        if !model.trim().is_empty() {
            println!("[vox] model {model:?} doesn't fit provider {provider:?} — using {d:?}");
        }
        d
    };
    let dictation_format = persisted
        .get("dictation_format")
        .and_then(|v| v.as_str())
        .filter(|f| DICTATION_FORMATS.contains(f))
        .map(String::from)
        .unwrap_or_else(default_dictation_format);
    let stt_model = persisted
        .get("stt_model")
        .and_then(|v| v.as_str())
        .filter(|m| setup::STT_MODELS.iter().any(|(id, _, _)| id == m))
        .map(String::from)
        .unwrap_or_else(default_stt_model);
    let dictation_key = persisted
        .get("dictation_key")
        .and_then(|v| v.as_str())
        .filter(|k| hotkey::KEYS.contains(k))
        .map(String::from)
        .unwrap_or_else(default_dictation_key);
    let glass_transparency = persisted
        .get("glass_transparency")
        .and_then(|v| v.as_u64())
        .map(|n| n.min(100) as u8)
        .unwrap_or_else(default_glass_transparency);
    let glass_blur = parse_glass_blur(&persisted);
    let glass_style = parse_glass_style(&persisted);
    let wave_style = std::env::var("VOX_WAVE_STYLE")
        .ok()
        .and_then(|s| wave_glass::DimensionalStyle::from_name(&s))
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|| parse_wave_style(&persisted));
    let hermes_voice = persisted
        .get("hermes_voice")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    Settings {
        model,
        language,
        agent_reply,
        agent_reply_max_chars,
        tts_engine,
        provider,
        dictation_format,
        stt_model,
        dictation_key,
        backend,
        hermes_voice,
        glass_transparency,
        glass_blur,
        glass_style,
        wave_style,
    }
}

fn save_settings(s: &Settings) {
    let p = settings_path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    // Serialize the struct rather than hand-building the object: the old
    // key-by-key version silently dropped any field someone forgot to add.
    if let Ok(v) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(p, v);
    }
}

// ── Project registry ─────────────────────────────────────────────────────────

fn registry_path() -> PathBuf {
    home().join(".vox/projects.json")
}

pub fn load_registry() -> serde_json::Map<String, Value> {
    std::fs::read_to_string(registry_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn ensure_registry(active_project: &str) {
    let p = registry_path();
    if p.exists() {
        return;
    }
    let name = std::path::Path::new(active_project)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let mut map = serde_json::Map::new();
    map.insert(name.clone(), Value::String(active_project.to_string()));
    let _ = std::fs::write(&p, serde_json::to_string_pretty(&Value::Object(map)).unwrap());
    println!("[vox] created ~/.vox/projects.json with \"{name}\"");
}

// ── Shared state ─────────────────────────────────────────────────────────────

pub struct Paths {
    pub stt_script: Option<PathBuf>,
    pub tts_script: Option<PathBuf>,
    pub tts_piper_script: Option<PathBuf>,
    pub tts_qwen_script: Option<PathBuf>,
    /// The dedicated ~/.vox/venv-qwen interpreter. No system-python fallback:
    /// a python without mlx_audio would just report a missing dependency at
    /// every launch.
    pub tts_qwen_python: Option<PathBuf>,
    pub stt_python: Option<PathBuf>,
    pub tts_python: Option<PathBuf>,
    pub whisper_cli: Option<PathBuf>,
    pub claude_cli: Option<PathBuf>,
}

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub history: Mutex<Vec<Value>>,
    pub stt: Mutex<Option<daemons::DaemonHandle>>,
    pub tts: Mutex<Option<daemons::DaemonHandle>>,
    /// (play id, done sender) for the sentence currently playing. The id lets
    /// audio_done ignore stale acks — a failed Audio load can fire twice
    /// (onerror + play().catch), and a duplicate ack must not consume the
    /// NEXT sentence's sender.
    pub audio_done: Mutex<Option<(u64, std::sync::mpsc::Sender<()>)>>,
    /// Monotonic id source for play-wav events.
    pub play_id: AtomicU64,
    /// Agents Vox has running, in launch order. Replaces the old bare counter:
    /// an announcement has to name WHICH agent finished, and the concurrency
    /// cap has to count slots reserved before a process even exists.
    pub agents: Mutex<Vec<agents::AgentJob>>,
    pub agent_seq: AtomicU64,
    pub active_project: Mutex<String>,
    pub startup_brief_done: AtomicBool,
    /// Interrupt GENERATION — bumped by the `interrupt` command (⌥Space /
    /// barge-in). Sessions capture the value at creation and treat any later
    /// mismatch as "cancelled". A counter (not a bool) so an old interrupt can
    /// never be un-armed by a later turn and resurrect a killed session.
    pub interrupt_gen: AtomicU64,
    pub paths: Mutex<Paths>,
    pub speak_lock: Mutex<()>,
    /// Renderer pill state, mirrored from `setState` (see UI_* below). The
    /// backend otherwise has NO way to know the mic is open — that lives
    /// entirely in the webview — and speaking into an open mic feeds Vox's own
    /// voice back to its VAD. Proactive speech only starts from a resting code.
    pub ui_busy: AtomicU8,
    /// Unix seconds of the last `ui_state` call. A webview that dies mid-turn
    /// would otherwise pin `ui_busy` to a busy code forever.
    pub ui_busy_at: AtomicU64,
    /// Finished agent answers, newest last. Kept OUT of `history` on purpose —
    /// history is replayed into every model call.
    pub agent_results: Mutex<VecDeque<announce::AgentResult>>,
    /// Announcements waiting to be spoken, plus the condvar the drainer parks
    /// on. Durable: an interrupted batch comes back here.
    pub announce_q: Arc<(Mutex<announce::Queue>, Condvar)>,
    /// Unix seconds of the last spoken "I could do X next" offer.
    pub last_proposal_at: AtomicU64,
    /// The blocked agent a bare "oui" / "non" answers, for a short window
    /// after its announcement was spoken. See `quick_reply.rs`.
    pub quick_reply: Mutex<Option<quick_reply::QuickReply>>,
    /// (cwd, unix) for agents Vox launched recently. Guards against announcing
    /// the same work twice should a Conductor bridge ever exist. (Conductor
    /// backend only: an Orca agent lives in Orca, so the watcher is the one voice.)
    pub vox_cwds: Mutex<Vec<(String, u64)>>,
    /// Agents Vox started inside Orca (newest last), so "stop" can close their
    /// tabs. Orca owns the process; this only remembers how to reach it.
    pub orca_launches: Mutex<Vec<orca::LaunchRecord>>,
    /// Agents working in Orca right now (any origin), refreshed by the watcher.
    /// Only feeds the pill's badge.
    pub orca_working: AtomicUsize,
}

// Renderer pill states, mirrored into `AppState::ui_busy`. Kept in sync with
// UI_CODES in renderer/index.html.
pub const UI_IDLE: u8 = 0;
pub const UI_RUNNING: u8 = 5;
/// After this long without a `ui_state` update, treat a busy code as stale.
const UI_BUSY_STALE_SECS: u64 = 90;

/// True when the renderer is at rest — nothing is being said, heard, or thought
/// about — so Vox may speak on its own initiative.
pub fn ui_at_rest(state: &Arc<AppState>) -> bool {
    let code = state.ui_busy.load(Ordering::SeqCst);
    if code == UI_IDLE || code == UI_RUNNING {
        return true;
    }
    // Fail open on a stale reading: a wedged webview must not mute Vox forever.
    let at = state.ui_busy_at.load(Ordering::SeqCst);
    now_unix().saturating_sub(at) > UI_BUSY_STALE_SECS
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ── Microphone permission (macOS TCC) ────────────────────────────────────────
// WKWebView's getUserMedia returns a "live" track but delivers SILENCE until the
// host app holds a TCC microphone grant — wry auto-grants at the WebKit layer
// yet never fires the OS prompt, so the mic sandbox extension can't be created
// ("Could not create a 'com.apple.webkit.microphone' sandbox extension"). We
// trigger the real prompt ourselves via AVFoundation; once the user allows it
// (persisted against our stable app.vox.bar signature), the webview mic works.
#[cfg(target_os = "macos")]
fn request_microphone_access() {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    unsafe {
        // AVMediaTypeAudio is the string constant "soun".
        let audio_type = NSString::from_str("soun");
        let cls = class!(AVCaptureDevice);
        // AVAuthorizationStatus: 0=notDetermined 1=restricted 2=denied 3=authorized
        let status: isize = msg_send![cls, authorizationStatusForMediaType: &*audio_type];
        println!("[vox] microphone TCC status = {status} (0=undetermined 1=restricted 2=denied 3=authorized)");
        if status == 3 {
            return;
        }
        if status == 2 {
            eprintln!("[vox] microphone DENIED — enable it in System Settings > Privacy & Security > Microphone");
            return;
        }
        // notDetermined -> fire the prompt. Heap block: the callback runs later,
        // after this fn returns, so a stack block would be freed too early.
        let handler: RcBlock<dyn Fn(Bool)> = RcBlock::new(|granted: Bool| {
            println!("[vox] microphone access granted = {}", granted.as_bool());
        });
        let _: () = msg_send![cls, requestAccessForMediaType: &*audio_type, completionHandler: &*handler];
    }
}


// ── Pill geometry: fixed envelope, native blur animated by Core Animation ────
// The window is a FIXED transparent ENV_W x ENV_H envelope, never resized after
// setup. Resizing a native window per frame is non-atomic (size and position
// are separate calls) and the WKWebView relayouts a frame late — grey band,
// bar jumping. Instead the page animates the pill's visible shape in CSS and
// natively we animate ONLY the NSVisualEffectView (the blur) to the same rect
// with the same curve + duration, composited by Core Animation. The pill is
// always bottom-centered in the envelope.

pub const ENV_W: f64 = 520.0;
pub const ENV_H: f64 = 640.0;

/// Rect in contentView coordinates (AppKit: origin bottom-left) — or, for the
/// hit rect, offset by the window frame origin into screen coordinates.
#[derive(Clone, Copy)]
struct PillRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl PillRect {
    fn union(self, o: PillRect) -> PillRect {
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = (self.x + self.w).max(o.x + o.w);
        let y1 = (self.y + self.h).max(o.y + o.h);
        PillRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }
}

fn pill_rect(width: f64, height: f64) -> PillRect {
    PillRect { x: (ENV_W - width) / 2.0, y: 0.0, w: width, h: height }
}

/// The pill animation in flight: from → to over `dur`, on the shared curve.
/// The poller uses the UNION of from+to as the hit rect until it ends, so the
/// growing/shrinking pill never outruns its own click-through hit area, and
/// interpolates the native corner radius from it every tick.
#[derive(Clone, Copy)]
struct PillAnim {
    from: PillRect,
    to: PillRect,
    start: std::time::Instant,
    dur: Duration,
}

impl PillAnim {
    fn progress(&self, now: std::time::Instant) -> f64 {
        if self.dur.is_zero() {
            return 1.0;
        }
        let x = (now.saturating_duration_since(self.start).as_secs_f64() / self.dur.as_secs_f64())
            .clamp(0.0, 1.0);
        pill_ease(x)
    }
    fn height_at(&self, now: std::time::Instant) -> f64 {
        let p = self.progress(now);
        self.from.h + (self.to.h - self.from.h) * p
    }
    fn rect_at(&self, now: std::time::Instant) -> PillRect {
        let p = self.progress(now);
        let w = self.from.w + (self.to.w - self.from.w) * p;
        pill_rect(w, self.height_at(now))
    }
    fn running(&self, now: std::time::Instant) -> bool {
        now < self.start + self.dur
    }
}

/// cubic-bezier(0.32, 0.72, 0, 1) — the same curve as the CSS --pill-ease and
/// the CAMediaTimingFunction in set_pill_frame. Solves x(s) = t by bisection.
fn pill_ease(t: f64) -> f64 {
    const P1: (f64, f64) = (0.32, 0.72);
    const P2: (f64, f64) = (0.0, 1.0);
    let bez = |s: f64, a: f64, b: f64| {
        let r = 1.0 - s;
        3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if bez(mid, P1.0, P2.0) < t { lo = mid } else { hi = mid }
    }
    bez((lo + hi) / 2.0, P1.1, P2.1)
}

static PILL_STATE: Mutex<Option<PillAnim>> = Mutex::new(None);
static PILL_BASE: PillRect = PillRect { x: (ENV_W - BAR_W) / 2.0, y: 0.0, w: BAR_W, h: BAR_H };

/// The native view behind the pill: an NSGlassEffectView (Liquid Glass, macOS
/// 26+) or, before that, window-vibrancy's NSVisualEffectViewTagged. Both take
/// setCornerRadius:. Only ever dereferenced on the main thread.
#[cfg(target_os = "macos")]
static PILL_BG_VIEW: AtomicUsize = AtomicUsize::new(0);
/// The frosted (NSVisualEffectView) and Liquid Glass (NSGlassEffectView,
/// macOS 26+) views; exactly one is visible and mirrored in PILL_BG_VIEW.
#[cfg(target_os = "macos")]
static FROSTED_VIEW: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static GLASS_VIEW: AtomicUsize = AtomicUsize::new(0);
/// True when NSGlassEffectView exists on this macOS (Liquid Glass available).
static LIQUID_GLASS: AtomicBool = AtomicBool::new(false);
/// True when the visible background is Liquid Glass (the effective style).
static LIQUID_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Last blur applied, so a style switch can re-apply it to the new view.
#[cfg(target_os = "macos")]
static BLUR_NOW: AtomicU8 = AtomicU8::new(100);
/// Last radius pushed to the native view (f64 bits), to skip no-op sets.
#[cfg(target_os = "macos")]
static PILL_RADIUS_NOW: AtomicU64 = AtomicU64::new(0);
/// True while collapsed to the invisible resting state (hides the native
/// glass/blur view completely so Vox is transparent and invisible at rest).
static PILL_COLLAPSED: AtomicBool = AtomicBool::new(true);

/// Corner radius for a given height: 0 at the collapsed invisible resting
/// state, interpolating smoothly up to a 28pt capsule when panels open.
fn radius_for(h: f64) -> f64 {
    if h <= BAR_H {
        RECT_RADIUS
    } else {
        let t = ((h - BAR_H) / (40.0 - BAR_H)).clamp(0.0, 1.0);
        (RECT_RADIUS + (h / 2.0 - RECT_RADIUS) * t).min(PILL_RADIUS)
    }
}

fn current_hit_rect() -> PillRect {
    let g = PILL_STATE.lock().unwrap();
    match *g {
        Some(a) => {
            if a.running(std::time::Instant::now()) { a.from.union(a.to) } else { a.to }
        }
        None => PILL_BASE,
    }
}

/// Main thread only. Keeps the native corner radius a true capsule at every
/// frame. Not left to Core Animation: the glass view's cornerRadius isn't an
/// animatable key, and a fixed radius on a shrinking pill reads as a squircle
/// (or worse, overshoots on the 28pt bead).
#[cfg(target_os = "macos")]
unsafe fn sync_pill_radius() {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let view = PILL_BG_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    if view.is_null() {
        return;
    }
    let h = match *PILL_STATE.lock().unwrap() {
        Some(a) => a.height_at(std::time::Instant::now()),
        None => PILL_BASE.h,
    };
    let r = (radius_for(h) * 2.0).round() / 2.0;
    if PILL_RADIUS_NOW.swap(r.to_bits(), Ordering::SeqCst) != r.to_bits() {
        let _: () = msg_send![view, setCornerRadius: r];
    }
}

/// The class the pill window is converted to: an NSPanel subclass built at
/// runtime that reports an active appearance even when it isn't key.
///
/// Liquid Glass draws differently by window state: a key window gets the full
/// lensing/refraction, anything else gets a flat frosted blur. The pill is a
/// non-activating panel, so it is NEVER key, and the moment another app is
/// clicked the glass went milky. (The old NSVisualEffectView fallback never had
/// this problem: window-vibrancy pins its `state` to Active.) Probed on macOS
/// 26.7: of the window's appearance hooks only
/// `_hasActiveAppearanceIgnoringKeyFocus` drives the glass, and answering YES
/// restores the refraction while unfocused. Private selector, so the override
/// is inert if a future OS stops asking for it. Falls back to plain NSPanel.
#[cfg(target_os = "macos")]
unsafe fn pill_panel_class() -> Option<*mut objc2::runtime::AnyClass> {
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use std::sync::OnceLock;

    unsafe extern "C-unwind" fn always_active(_this: *mut AnyObject, _cmd: Sel) -> Bool {
        Bool::YES
    }

    static CLASS: OnceLock<usize> = OnceLock::new();
    let addr = *CLASS.get_or_init(|| unsafe {
        let Some(panel) = AnyClass::get(c"NSPanel") else { return 0 };
        let sub = objc2::ffi::objc_allocateClassPair(panel, c"VoxPillPanel".as_ptr(), 0);
        if sub.is_null() {
            return panel as *const AnyClass as usize;
        }
        let imp: unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool = always_active;
        objc2::ffi::class_addMethod(
            sub,
            Sel::register(c"_hasActiveAppearanceIgnoringKeyFocus"),
            std::mem::transmute::<
                unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool,
                Imp,
            >(imp),
            c"B@:".as_ptr(),
        );
        objc2::ffi::objc_registerClassPair(sub);
        sub as usize
    });
    (addr != 0).then_some(addr as *mut AnyClass)
}

/// Liquid Glass style. Always "clear": the "regular" style lays its own dark
/// frosted wash over the pill (with the dark appearance pinned), which read as
/// a black veil snapping on below 50%. The slider is now purely the CSS tint,
/// so it changes continuously with no jump. `transparency` kept for callers.
fn apply_glass_style(app: &AppHandle, transparency: u8) {
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.run_on_main_thread(move || unsafe { set_glass_style(transparency) });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, transparency);
}

/// Switch the pill background between Liquid Glass and frosted, live.
fn apply_glass_style_kind(app: &AppHandle, kind: String) {
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.run_on_main_thread(move || unsafe { set_glass_style_kind(&kind) });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, kind);
}

/// Main thread only. Shows the chosen view, hides the other, and copies the
/// current frame + radius over (the pill animation only drives PILL_BG_VIEW, so
/// the hidden one has a stale rect). "liquid" falls back to frosted when
/// NSGlassEffectView is missing.
#[cfg(target_os = "macos")]
unsafe fn set_glass_style_kind(kind: &str) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let frosted = FROSTED_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    let glass = GLASS_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    let liquid = kind == "liquid" && !glass.is_null();
    let (target, other) = if liquid { (glass, frosted) } else { (frosted, glass) };
    if target.is_null() {
        return;
    }
    let cur = PILL_BG_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    if !cur.is_null() && cur != target {
        let frame: objc2_foundation::NSRect = msg_send![cur, frame];
        let _: () = msg_send![target, setFrame: frame];
    }
    let r = f64::from_bits(PILL_RADIUS_NOW.load(Ordering::SeqCst));
    if r > 0.0 {
        let _: () = msg_send![target, setCornerRadius: r];
    }
    let _: () = msg_send![target, setHidden: false];
    if !other.is_null() {
        let _: () = msg_send![other, setHidden: true];
    }
    PILL_BG_VIEW.store(target as usize, Ordering::SeqCst);
    LIQUID_ACTIVE.store(liquid, Ordering::SeqCst);
    // PILL_BG_VIEW changed: re-apply blur and the Liquid Glass "clear" style.
    let b = BLUR_NOW.load(Ordering::SeqCst);
    set_glass_blur(b);
    set_glass_style(0);
}

/// Blur strength = opacity of the native blur view, independent from the CSS tint.
fn apply_glass_blur(app: &AppHandle, blur: u8) {
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.run_on_main_thread(move || unsafe { set_glass_blur(blur) });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, blur);
}

#[cfg(target_os = "macos")]
unsafe fn set_glass_blur(blur: u8) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    BLUR_NOW.store(blur, Ordering::SeqCst);
    let view = PILL_BG_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    if view.is_null() {
        return;
    }
    let alpha = if PILL_COLLAPSED.load(Ordering::SeqCst) {
        0.0
    } else {
        blur_alpha(blur)
    };
    let _: () = msg_send![view, setAlphaValue: alpha];
}

#[cfg(target_os = "macos")]
unsafe fn set_glass_style(transparency: u8) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Sel};
    if !LIQUID_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let view = PILL_BG_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
    if view.is_null() {
        return;
    }
    let sel = Sel::register(c"setStyle:");
    let ok: bool = msg_send![view, respondsToSelector: sel];
    if ok {
        // NSGlassEffectViewStyleRegular = 0, NSGlassEffectViewStyleClear = 1
        let _ = transparency;
        let style: isize = 1;
        let _: () = msg_send![view, setStyle: style];
    }
}

#[tauri::command]
fn hermes_info() -> Value {
    json!({ "installed": hermes::is_installed() })
}

#[tauri::command]
fn glass_info() -> Value {
    json!({
        "liquid_glass": LIQUID_GLASS.load(Ordering::SeqCst),
        "dimensional_wave": wave_glass::is_attached(),
        "wave_style": wave_glass::current_style().as_str(),
        "glass_style": if LIQUID_ACTIVE.load(Ordering::SeqCst) { "liquid" } else { "frosted" },
    })
}

fn position_bottom_center(window: &WebviewWindow) {
    if let Ok(Some(mon)) = window.primary_monitor() {
        let scale = mon.scale_factor();
        let ms = mon.size().to_logical::<f64>(scale);
        // Pill bottom stays 96pt above the screen bottom (clear the dock).
        let x = (ms.width - ENV_W) / 2.0;
        let y = ms.height - ENV_H - 96.0;
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));
    }
}

// ── Commands ─────────────────────────────────────────────────────────────────

#[tauri::command]
fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
async fn list_models(provider: Option<String>) -> Vec<String> {
    let provider = provider.unwrap_or_else(persisted_provider);
    tauri::async_runtime::spawn_blocking(move || match provider.as_str() {
        // Ollama is the only provider that can be enumerated live; everything
        // else gets a curated shortlist, because these run on EVERY voice turn
        // and the big models are the wrong tool for a one-sentence reply.
        "ollama" => ureq::get("http://localhost:11434/api/tags")
            .timeout(Duration::from_secs(3))
            .call()
            .ok()
            .and_then(|r| r.into_json::<Value>().ok())
            .and_then(|v| v.get("models").and_then(|m| m.as_array()).cloned())
            .map(|arr| {
                let mut names: Vec<String> = arr
                    .iter()
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(String::from))
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default(),
        "anthropic" => ["claude-haiku-4-5", "claude-sonnet-5", "claude-opus-5"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        "openai" => ["gpt-4o-mini", "gpt-4o"].iter().map(|s| s.to_string()).collect(),
        // The CLI decides its own model (whatever you're signed in with), so
        // there is nothing to choose here.
        _ => vec!["subscription".to_string()],
    })
    .await
    .unwrap_or_default()
}

/// Whether each provider can actually be used right now, so the picker can grey
/// out what would fail and say why.
#[tauri::command]
fn provider_status() -> Value {
    let mut out = serde_json::Map::new();
    for p in brain::PROVIDERS {
        let b = brain::resolve(p, "");
        let why = b.unavailable();
        out.insert(
            p.to_string(),
            json!({ "ok": why.is_none(), "detail": why.unwrap_or_default() }),
        );
    }
    Value::Object(out)
}

/// First-run setup: probe the local stack (Python, venv, Whisper/Kokoro/Piper,
/// voices, system tools). The renderer renders this as status chips.
#[tauri::command]
fn probe_setup() -> Value {
    setup::probe()
}

/// Auto-install the missing speech stack into `~/.vox/venv`, streaming progress
/// via `setup-log` events. On success, re-resolves paths and starts the
/// daemons so the recap plays right after install.
#[tauri::command]
async fn run_setup(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let st = state.inner().clone();
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let res = setup::run_setup(&handle, &st);
        if res.is_ok() {
            daemons::init_paths(&st, &handle);
            daemons::start_stt(&st);
            daemons::start_tts(&st, handle.clone());
        }
        res
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_settings(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    next: Value,
) -> Result<Value, String> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut restart = false;
        let mut engine_changed = false;
        let mut stt_changed = false;
        let mut key_changed = false;
        {
            let mut settings = st.settings.lock().unwrap();
            if let Some(m) = next.get("model").and_then(|v| v.as_str()) {
                if !m.is_empty() && m != settings.model {
                    settings.model = m.to_string();
                }
            }
            if let Some(l) = next.get("language").and_then(|v| v.as_str()) {
                if (l == "fr" || l == "en") && l != settings.language {
                    settings.language = l.to_string();
                    restart = true;
                }
            }
            // No daemon restart: this is read per announcement, not at spawn.
            if let Some(r) = next.get("agent_reply").and_then(|v| v.as_str()) {
                if AGENT_REPLY_MODES.contains(&r) {
                    settings.agent_reply = r.to_string();
                }
            }
            if let Some(n) = next.get("agent_reply_max_chars").and_then(|v| v.as_u64()) {
                settings.agent_reply_max_chars = (n as usize).clamp(120, 2000);
            }
            if let Some(pv) = next.get("provider").and_then(|v| v.as_str()) {
                if brain::PROVIDERS.contains(&pv) {
                    settings.provider = pv.to_string();
                }
                // Re-check unconditionally, NOT only when the provider changed:
                // the two can already be out of step (env var, edited file), and
                // picking the provider that is displayed must repair that rather
                // than be a no-op.
                if !brain::model_fits(&settings.provider, &settings.model) {
                    settings.model = brain::default_model(&settings.provider).to_string();
                }
            }
            if let Some(f) = next.get("dictation_format").and_then(|v| v.as_str()) {
                if DICTATION_FORMATS.contains(&f) {
                    settings.dictation_format = f.to_string();
                }
            }
            if let Some(m) = next.get("stt_model").and_then(|v| v.as_str()) {
                if m != settings.stt_model && setup::STT_MODELS.iter().any(|(id, _, _)| *id == m) {
                    settings.stt_model = m.to_string();
                    stt_changed = true;
                }
            }
            if let Some(k) = next.get("dictation_key").and_then(|v| v.as_str()) {
                if k != settings.dictation_key && hotkey::KEYS.contains(&k) {
                    settings.dictation_key = k.to_string();
                    key_changed = true;
                }
            }
            // No restart: every workspace lookup re-reads it.
            if let Some(b) = next.get("backend").and_then(|v| v.as_str()) {
                let b = b.to_lowercase();
                if BACKENDS.contains(&b.as_str()) {
                    settings.backend = b;
                }
            }
            // Read per tick by the Hermes watcher: no restart.
            if let Some(h) = next.get("hermes_voice").and_then(|v| v.as_bool()) {
                settings.hermes_voice = h;
            }
            // Pure appearance / UI timing: no restart, applied right here.
            if let Some(t) = next.get("glass_transparency").and_then(|v| v.as_u64()) {
                settings.glass_transparency = t.min(100) as u8;
                apply_glass_style(&app, settings.glass_transparency);
            }
            if next.get("glass_blur").and_then(|v| v.as_u64()).is_some() {
                settings.glass_blur = parse_glass_blur(&next);
                apply_glass_blur(&app, settings.glass_blur);
            }
            if next.get("glass_style").is_some() {
                settings.glass_style = parse_glass_style(&next);
                apply_glass_style_kind(&app, settings.glass_style.clone());
            }
            if next.get("wave_style").is_some() {
                settings.wave_style = parse_wave_style(&next);
                wave_glass::update_style(&settings.wave_style);
            }
            if let Some(e) = next.get("tts_engine").and_then(|v| v.as_str()) {
                let e = e.to_lowercase();
                if TTS_ENGINES.contains(&e.as_str()) && e != settings.tts_engine {
                    settings.tts_engine = e;
                    restart = true;
                    engine_changed = true;
                }
            }
            save_settings(&settings);
        }
        if restart {
            if !engine_changed {
                // Language change: reset the conversation so the model doesn't
                // carry wrong-language turns. An engine change is not a
                // conversation change.
                st.history.lock().unwrap().clear();
            }
            daemons::restart_daemons(&st, app.clone());
        } else if stt_changed {
            daemons::restart_stt(&st);
        }
        if key_changed {
            apply_dictation_key(&app, &st.settings.lock().unwrap().dictation_key);
        }
        // The whole point of an A/B is hearing the new voice NOW.
        // `startup_brief_done` stays true, so nothing else would speak until
        // the next turn and the change would feel like it did nothing.
        if engine_changed {
            let (st2, app2) = (st.clone(), app.clone());
            std::thread::spawn(move || {
                for _ in 0..200 {
                    let ready = st2.tts.lock().unwrap().as_ref().map(|d| d.is_ready()).unwrap_or(false);
                    if ready {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let en = st2.settings.lock().unwrap().language == "en";
                speech::speak(&app2, &st2, tts_sample_line(en));
            });
        }
        let s = st.settings.lock().unwrap().clone();
        let mut out = serde_json::to_value(&s).unwrap_or_else(|_| json!({}));
        let _ = app.emit(SETTINGS_CHANGED_EVENT, &out);
        out["restarted"] = json!(restart || stt_changed);
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Not "hello": the sample has to exercise what the A/B is actually about —
/// a project name, accents, an acronym, and digits.
fn tts_sample_line(en: bool) -> &'static str {
    if en {
        "The agent on marseille is done — pull request 42 is ready for review."
    } else {
        "L'agent sur marseille a terminé, la pull request numéro 42 est prête à relire."
    }
}

#[tauri::command]
async fn voice_input(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    wav: String,
) -> Result<(), String> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // NOTE: no interrupt reset here. Interruption is generation-based —
        // new sessions capture the current generation and are unaffected by
        // past interrupts, while a killed recap stays killed even if the user
        // immediately asks something (clearing a global flag here used to
        // resurrect the aborted recap's advice stream).
        use base64::Engine;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&wav) else {
            let _ = app.emit("speaking-done", ());
            return;
        };
        let tmp = std::env::temp_dir().join(format!(
            "vox_{}.wav",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        if std::fs::write(&tmp, &bytes).is_err() {
            let _ = app.emit("speaking-done", ());
            return;
        }

        // Prime Whisper with the Orca names (empty catalog when Orca is
        // unavailable → default prompt) and fix near-misses afterwards.
        let fr = st.settings.lock().unwrap().language.starts_with("fr");
        let cands = workspace::catalog();
        let names = vocab::catalog_terms(&cands);
        let prompt = vocab::assistant_prompt(fr, &names);
        let transcript = speech::transcribe_with_prompt(&st, &tmp, prompt.as_deref());
        let (transcript, changes) = vocab::correct_with_changes(&transcript, &vocab::fuzzy_terms(&cands));
        suggest_from_changes(&changes);
        let _ = std::fs::remove_file(&tmp);

        if transcript.is_empty() {
            let _ = app.emit("speaking-done", ());
            return;
        }
        // Renderer reveals this letter by letter.
        let _ = app.emit("transcript", &transcript);

        // Streams the reply to TTS as it generates and guarantees a
        // speaking-done on every path.
        llm::ask_ollama(&app, &st, &transcript);
    })
    .await
    .map_err(|e| e.to_string())
}

/// The ⌥⇧Space combination goes through the global-shortcut plugin; every
/// other dictation key through the event tap (hotkey.rs).
fn alt_shift_space() -> Shortcut {
    Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::Space)
}

fn apply_dictation_key(app: &AppHandle, key: &str) {
    let k = hotkey::Key::parse(key);
    hotkey::set_key(k);
    let gs = app.global_shortcut();
    let combo = alt_shift_space();
    let r = if k == hotkey::Key::AltShiftSpace {
        if gs.is_registered(combo) { Ok(()) } else { gs.register(combo) }
    } else if gs.is_registered(combo) {
        gs.unregister(combo)
    } else {
        Ok(())
    };
    if let Err(e) = r {
        eprintln!("[vox] dictation key {key}: {e}");
    }
    println!("[vox] dictation key = {key}");
}

#[tauri::command]
fn settings_defaults() -> Settings {
    Settings::default()
}

#[tauri::command]
fn stt_models() -> Vec<Value> {
    setup::STT_MODELS
        .iter()
        .map(|(id, label, detail)| json!({ "id": id, "label": label, "detail": detail, "installed": setup::stt_installed(id) }))
        .collect()
}

#[tauri::command]
async fn install_stt(app: AppHandle, model: String) -> Result<Value, String> {
    if !setup::STT_MODELS.iter().any(|(id, _, _)| *id == model) {
        return Err(format!("unknown model \"{model}\""));
    }
    tauri::async_runtime::spawn_blocking(move || setup::install_stt(&app, &model))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn accessibility_status() -> bool {
    dictation::accessibility_trusted(false)
}

#[tauri::command]
async fn request_accessibility() -> bool {
    tauri::async_runtime::spawn_blocking(|| {
        if dictation::accessibility_trusted(true) {
            return true;
        }
        // Re-check for up to ~2 s: the grant may land just after the prompt.
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if dictation::accessibility_trusted(false) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

#[tauri::command]
fn fn_key_status() -> Value {
    json!({ "globe_does_nothing": hotkey::globe_does_nothing() })
}

/// Queue near-miss corrections so Settings can offer to keep them (never
/// written without the user's validation).
fn suggest_from_changes(changes: &[(String, String)]) {
    if changes.is_empty() {
        return;
    }
    let known: Vec<(String, String)> =
        dictation::load_vocabulary().replacements.into_iter().map(|r| (r.from, r.to)).collect();
    vocab::queue_suggestions(changes, &known);
}

#[tauri::command]
fn get_vocab_suggestions() -> Vec<(String, String)> {
    vocab::pending_suggestions()
}

/// Accept (adds `from => to` to vocabulary.json) or dismiss a suggestion.
#[tauri::command]
fn resolve_vocab_suggestion(from: String, accept: bool) -> Result<(), String> {
    let Some((from, to)) = vocab::take_suggestion(&from) else { return Ok(()) };
    if accept {
        let mut v = dictation::load_vocabulary();
        if !v.replacements.iter().any(|r| r.from.eq_ignore_ascii_case(&from)) {
            v.replacements.push(dictation::Replacement { from, to });
            dictation::save_vocabulary(v)?;
        }
    }
    Ok(())
}

#[tauri::command]
fn get_vocabulary() -> dictation::Vocabulary {
    dictation::load_vocabulary()
}

#[tauri::command]
fn set_vocabulary(vocab: dictation::Vocabulary) -> Result<(), String> {
    dictation::save_vocabulary(vocab)
}

#[tauri::command]
fn audio_done(state: tauri::State<'_, Arc<AppState>>, id: u64) {
    let mut guard = state.audio_done.lock().unwrap();
    // Only honor the ack for the sentence that's actually playing.
    if guard.as_ref().is_some_and(|(cur, _)| *cur == id) {
        if let Some((_, tx)) = guard.take() {
            let _ = tx.send(());
        }
    }
}

/// Animate the native blur to the pill's new size (the page animates the
/// visible shape itself). Same curve as the CSS: cubic-bezier(0.32,0.72,0,1).
#[tauri::command]
fn set_pill_frame(window: WebviewWindow, width: f64, height: f64, duration_ms: u64) {
    let target = pill_rect(width, height);
    let collapsed = width <= BAR_W + 0.5 || height <= BAR_H + 0.5;
    PILL_COLLAPSED.store(collapsed, Ordering::SeqCst);
    wave_glass::update_panels_open(!collapsed);
    {
        let mut g = PILL_STATE.lock().unwrap();
        let now = std::time::Instant::now();
        // Start from where the pill IS (mid-flight if interrupted), like the
        // CSS transition and Core Animation both do.
        let from = g.map(|a| a.rect_at(now)).unwrap_or(PILL_BASE);
        *g = Some(PillAnim { from, to: target, start: now, dur: Duration::from_millis(duration_ms) });
    }
    #[cfg(target_os = "macos")]
    {
        let bg_alpha = if collapsed {
            0.0
        } else {
            blur_alpha(BLUR_NOW.load(Ordering::SeqCst))
        };
        let _ = window.run_on_main_thread(move || unsafe {
            use objc2::msg_send;
            use objc2::runtime::{AnyClass, AnyObject};
            use objc2_foundation::{NSPoint, NSRect, NSSize};
            let view = PILL_BG_VIEW.load(Ordering::SeqCst) as *mut AnyObject;
            if view.is_null() {
                return;
            }
            sync_pill_radius();
            let rect = NSRect::new(
                NSPoint::new(target.x, target.y),
                NSSize::new(target.w, target.h),
            );
            if duration_ms == 0 {
                let _: () = msg_send![view, setFrame: rect];
                let _: () = msg_send![view, setAlphaValue: bg_alpha];
                return;
            }
            let _: () = msg_send![AnyClass::get(c"NSAnimationContext").unwrap(), beginGrouping];
            let ctx: *mut AnyObject =
                msg_send![AnyClass::get(c"NSAnimationContext").unwrap(), currentContext];
            let _: () = msg_send![ctx, setDuration: duration_ms as f64 / 1000.0];
            if let Some(cls) = AnyClass::get(c"CAMediaTimingFunction") {
                // `functionWithControlPoints::::` has empty selector labels,
                // which msg_send! can't spell — register the Sel by hand.
                use objc2::runtime::Sel;
                use objc2::runtime::MessageReceiver;
                let sel = Sel::register(c"functionWithControlPoints::::");
                let tf: *mut AnyObject =
                    cls.send_message(sel, (0.32f32, 0.72f32, 0.0f32, 1.0f32));
                if !tf.is_null() {
                    let _: () = msg_send![ctx, setTimingFunction: tf];
                }
            }
            let _: () = msg_send![ctx, setAllowsImplicitAnimation: true];
            let anim: *mut AnyObject = msg_send![view, animator];
            let _: () = msg_send![anim, setFrame: rect];
            let _: () = msg_send![anim, setAlphaValue: bg_alpha];
            let _: () = msg_send![AnyClass::get(c"NSAnimationContext").unwrap(), endGrouping];
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Interrupt whatever Vox is currently saying — ⌥Space or barge-in. Bumps the
/// interrupt generation (cancelling every session/brief created before this
/// moment, permanently) and unblocks the current playback wait.
#[tauri::command]
fn interrupt(state: tauri::State<'_, Arc<AppState>>) {
    state.interrupt_gen.fetch_add(1, Ordering::SeqCst);
    if let Some((_, tx)) = state.audio_done.lock().unwrap().take() {
        let _ = tx.send(());
    }
}

/// Move the pill by a logical-pixel delta. The renderer owns dragging: see the
/// setMovableByWindowBackground call in `setup` for why AppKit can't.
#[tauri::command]
fn move_pill(window: WebviewWindow, dx: f64, dy: f64) {
    let scale = window.scale_factor().unwrap_or(2.0);
    if let Ok(pos) = window.outer_position() {
        let _ = window.set_position(tauri::LogicalPosition::new(
            pos.x as f64 / scale + dx,
            pos.y as f64 / scale + dy,
        ));
    }
}

/// Mirror the renderer's pill state into the backend. Called from `setState`
/// on every transition. Proactive speech (agent-completion announcements) waits
/// for a resting code — see `ui_at_rest`.
#[tauri::command]
fn ui_state(state: tauri::State<'_, Arc<AppState>>, code: u8) {
    state.ui_busy.store(code, Ordering::SeqCst);
    state.ui_busy_at.store(now_unix(), Ordering::SeqCst);
}

/// Install an optional speech engine (Qwen3-TTS). Separate from `run_setup`
/// on purpose: it must never gate launch.
#[tauri::command]
async fn install_engine(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    name: String,
) -> Result<Value, String> {
    if name != "qwen3" {
        return Err(format!("unknown engine \"{name}\""));
    }
    let st = state.inner().clone();
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let res = setup::install_qwen(&handle);
        if res.is_ok() {
            // Re-probe paths so the engine becomes selectable without a restart.
            daemons::init_paths(&st, &handle);
        }
        res
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Stop every running agent — voice ("stop", "arrête les agents") or a click on
/// the badge. A one-second remedy for ANY launch mistake, including ones a
/// confirmation prompt would never have caught (right repo, wrong task).
#[tauri::command]
fn kill_agents(app: AppHandle, state: tauri::State<'_, Arc<AppState>>) -> usize {
    agents::kill_all(&app, &state.inner().clone())
}

/// Finished agent answers, newest first — for the UI and for debugging.
#[tauri::command]
fn recent_results(state: tauri::State<'_, Arc<AppState>>) -> Vec<Value> {
    state
        .agent_results
        .lock()
        .unwrap()
        .iter()
        .rev()
        .map(|r| {
            json!({
                "project": r.project,
                "source": r.source,
                "outcome": r.outcome,
                "task": r.task,
                "answer": r.answer_full,
                "finished_unix": r.finished_unix,
            })
        })
        .collect()
}

/// Speak the announcement backlog now (badge click): clears the interrupt
/// back-off so held items go out on the drainer's next pass.
#[tauri::command]
fn speak_pending_announcements(state: tauri::State<'_, Arc<AppState>>) {
    announce::speak_now(&state.inner().clone());
}

/// Re-speak the most recent agent answer ("redis-moi ça").
#[tauri::command]
fn replay_last_result(app: AppHandle, state: tauri::State<'_, Arc<AppState>>) {
    let st = state.inner().clone();
    std::thread::spawn(move || {
        let (en, text) = {
            let s = st.settings.lock().unwrap();
            let en = s.language == "en";
            drop(s);
            let last = st.agent_results.lock().unwrap().back().cloned();
            let text = match last {
                Some(r) => announce::strip_for_speech(&r.answer_full, en),
                None => (if en { "Nothing to replay yet." } else { "Rien à redire pour l'instant." })
                    .to_string(),
            };
            (en, text)
        };
        let _ = en;
        speech::speak(&app, &st, &text);
    });
}

/// Re-run the worktree recap on demand (recap button next to the gear).
#[tauri::command]
fn replay_recap(app: AppHandle, state: tauri::State<'_, Arc<AppState>>) {
    let st = state.inner().clone();
    std::thread::spawn(move || {
        st.startup_brief_done.store(false, Ordering::SeqCst);
        if !workspace::speak_startup_brief(&app, &st) {
            // A button press deserves a reply even when there's nothing.
            let en = st.settings.lock().unwrap().language == "en";
            speech::speak(
                &app,
                &st,
                if en { "No active worktree to report." } else { "Aucun worktree actif à signaler." },
            );
        }
    });
}

// ── Version & updates ─────────────────────────────────────────────────────────

#[tauri::command]
fn get_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Compare dotted numeric versions ("0.10.0" > "0.9.9"). Non-numeric parts
/// compare as 0 — good enough for our tag scheme.
fn version_gt(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.split(['.', '-', '+'])
            .map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>())
            .map(|s| s.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Ask GitHub for the latest release and report whether it's newer. Full
/// silent auto-install needs tauri-plugin-updater + a signed feed + release CI;
/// for now this surfaces the update and one-click opens the download.
#[tauri::command]
async fn check_update() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let current = env!("CARGO_PKG_VERSION").to_string();
        let latest_tag = ureq::get("https://api.github.com/repos/justeozan/vox/releases/latest")
            .set("User-Agent", "vox-updater")
            .set("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(8))
            .call()
            .ok()
            .and_then(|r| r.into_json::<Value>().ok())
            .and_then(|v| v.get("tag_name").and_then(|t| t.as_str()).map(String::from));

        match latest_tag {
            Some(tag) => {
                let latest = tag.trim_start_matches('v').to_string();
                json!({
                    "current": current,
                    "latest": latest,
                    "hasUpdate": version_gt(&latest, &current),
                    "url": licence::download_url("https://github.com/justeozan/vox/releases/latest"),
                })
            }
            // No releases yet / offline — report "up to date" rather than error.
            None => json!({ "current": current, "latest": current, "hasUpdate": false, "url": "" }),
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn licence_status() -> Value {
    licence::status()
}

#[tauri::command]
async fn licence_activate(app: AppHandle, key: String) -> Result<Value, String> {
    let res = tauri::async_runtime::spawn_blocking(move || licence::activate(&key))
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit("licence-changed", licence::status());
    res
}

#[tauri::command]
fn licence_clear(app: AppHandle) -> Value {
    licence::clear();
    let st = licence::status();
    let _ = app.emit("licence-changed", st.clone());
    st
}

/// Re-validate the stored key at launch, then every 12 h.
fn spawn_licence_refresh(app: AppHandle) {
    std::thread::spawn(move || loop {
        licence::refresh();
        let _ = app.emit("licence-changed", licence::status());
        std::thread::sleep(licence::REFRESH_EVERY);
    });
}

/// `vox://activate?key=...` stores the key and activates it.
fn handle_activation_urls(app: &AppHandle, urls: Vec<tauri::Url>) {
    for url in urls {
        if url.scheme() != "vox" || url.host_str() != Some("activate") {
            continue;
        }
        if let Some((_, key)) = url.query_pairs().find(|(k, _)| k == "key") {
            let (app, key) = (app.clone(), key.to_string());
            std::thread::spawn(move || {
                let _ = licence::activate(&key);
                let _ = app.emit("licence-changed", licence::status());
            });
        }
    }
}

/// Open a URL in the default browser (release download page).
#[tauri::command]
fn open_url(url: String) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("open").arg(&url).spawn();
    }
}

// ── Pronunciation dictionary ──────────────────────────────────────────────────

fn pronunciations_path() -> PathBuf {
    home().join(".vox/pronunciations.json")
}

/// Word → phonetic respelling, applied to TTS input so the voice says tricky
/// names the way you want (e.g. {"Orca": "orka"}). Edited via
/// ~/.vox/pronunciations.json. Voice-cloning is out of scope for Kokoro.
pub fn load_pronunciations() -> Vec<(String, String)> {
    std::fs::read_to_string(pronunciations_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .map(|m| {
            m.into_iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                .filter(|(k, _)| !k.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

// ── Mac-app chrome: menu bar, tray, show/hide ────────────────────────────────

/// Label and page of the Settings window (a second page next to the pill).
const SETTINGS_LABEL: &str = "settings";
const SETTINGS_PAGE: &str = "settings.html";
/// Event the pill listens to for live settings updates (no polling).
const SETTINGS_CHANGED_EVENT: &str = "settings-changed";

/// Open the Settings window, or focus it when it already exists (singleton).
/// ⌘, comes from the app menu and the tray, so it no longer steals Preferences
/// from every other app. The window is regular and focusable, never on top.
fn open_settings_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let built =
        WebviewWindowBuilder::new(app, SETTINGS_LABEL, WebviewUrl::App(SETTINGS_PAGE.into()))
            .title("Vox")
            .inner_size(720.0, 540.0)
            .resizable(false)
            .decorations(true)
            .always_on_top(false)
            .focused(true)
            .build();
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("[vox] settings window failed: {e}"),
    }
}

/// ⌘W: close the Settings window when it has focus, otherwise hide the pill.
fn close_front_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
        if w.is_focused().unwrap_or(false) {
            let _ = w.close();
            return;
        }
    }
    hide_pill(app);
}

/// Settings → pill: ask the pill to run the setup flow again.
#[tauri::command]
fn rerun_setup(app: AppHandle) {
    show_pill(&app);
    let _ = app.emit("setup-open", ());
}

/// Bring the pill back. `pill-shown` replays the entrance animation, which only
/// fires once the window is actually visible (see the startup re-show).
fn show_pill(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.emit("pill-shown", ());
    }
}

/// Hide, never destroy: the pill is the whole app, and a windowless-but-running
/// Vox would have no way back except the global shortcut.
fn hide_pill(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
}

fn toggle_pill(app: &AppHandle) {
    match app.get_webview_window("main").and_then(|w| w.is_visible().ok()) {
        Some(true) => hide_pill(app),
        _ => show_pill(app),
    }
}

/// Native menu bar. Without it an app has no ⌘Q / ⌘W / ⌘C and text fields in
/// settings lose copy-paste (the Edit items are what route those key
/// equivalents to the webview).
fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, Some("CmdOrCtrl+,"))?;
    let app_menu = Submenu::with_items(
        app,
        "Vox",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About Vox"), None)?,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window_menu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &MenuItem::with_id(app, "close-pill", "Close", true, Some("CmdOrCtrl+W"))?,
            &MenuItem::with_id(app, "show-pill", "Show Vox", true, None::<&str>)?,
        ],
    )?;
    Menu::with_items(app, &[&app_menu, &edit_menu, &window_menu])
}

/// Menu-bar icon: the way back to a hidden pill, and a Quit that is always
/// reachable. Menu clicks are handled by the app-wide `on_menu_event`.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "tray-toggle", "Show / Hide Vox", true, None::<&str>)?,
            &MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "tray-quit", "Quit Vox", true, None::<&str>)?,
        ],
    )?;
    let tray = TrayIconBuilder::new()
        .menu(&menu)
        .icon(tauri::include_image!("icons/tray-template.png"))
        .icon_as_template(true);
    tray.build(app)?;
    Ok(())
}

fn on_menu_event(app: &AppHandle, id: &str) {
    match id {
        "settings" => open_settings_window(app),
        "close-pill" => close_front_window(app),
        "show-pill" => show_pill(app),
        "tray-toggle" => toggle_pill(app),
        "tray-quit" => app.exit(0),
        _ => {}
    }
}

/// Runs on every way out (⌘Q, tray Quit, Dock Quit). Exiting the process does
/// not run Drop on managed state, so without this the Python speech daemons
/// and any running agents would be orphaned.
fn shutdown(app: &AppHandle, state: &Arc<AppState>) {
    audio_route::duck_other_audio(false);
    audio_route::restore_mic_route();
    // Local only: agents running in Orca outlive Vox and must not be closed by it.
    agents::kill_local(app, state);
    if let Ok(mut g) = state.stt.lock() {
        if let Some(mut d) = g.take() {
            d.kill();
        }
    }
    if let Ok(mut g) = state.tts.lock() {
        if let Some(mut d) = g.take() {
            d.kill();
        }
    }
}

// ── App entry ────────────────────────────────────────────────────────────────

pub fn run() {
    // First thing, so even startup failures land in the log.
    logfile::init();
    let settings = load_settings();
    // Write back immediately. load_settings repairs an incoherent
    // provider/model pair and fills in fields absent from an older file; without
    // this the file keeps contradicting the running app until some unrelated
    // setting happens to change.
    save_settings(&settings);
    let active_project = std::env::var("VOX_PROJECT")
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| home()).to_string_lossy().to_string());

    let state = Arc::new(AppState {
        settings: Mutex::new(settings),
        history: Mutex::new(Vec::new()),
        stt: Mutex::new(None),
        tts: Mutex::new(None),
        audio_done: Mutex::new(None),
        play_id: AtomicU64::new(0),
        agents: Mutex::new(Vec::new()),
        agent_seq: AtomicU64::new(0),
        active_project: Mutex::new(active_project),
        startup_brief_done: AtomicBool::new(false),
        interrupt_gen: AtomicU64::new(0),
        paths: Mutex::new(Paths {
            stt_script: None,
            tts_script: None,
            tts_piper_script: None,
            tts_qwen_script: None,
            tts_qwen_python: None,
            stt_python: None,
            tts_python: None,
            whisper_cli: None,
            claude_cli: None,
        }),
        speak_lock: Mutex::new(()),
        ui_busy: AtomicU8::new(UI_IDLE),
        ui_busy_at: AtomicU64::new(0),
        agent_results: Mutex::new(VecDeque::new()),
        announce_q: Arc::new((Mutex::new(announce::Queue::default()), Condvar::new())),
        last_proposal_at: AtomicU64::new(0),
        quick_reply: Mutex::new(None),
        vox_cwds: Mutex::new(Vec::new()),
        orca_launches: Mutex::new(Vec::new()),
        orca_working: AtomicUsize::new(0),
    });

    let alt_space = Shortcut::new(Some(Modifiers::ALT), Code::Space);
    let alt_shift_r = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyR);
    let dictate = alt_shift_space();
    let exit_state = state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_deep_link::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    // Dictation is push-to-talk: it needs the release too.
                    if shortcut == &dictate {
                        let _ = app;
                        dictation::on_key(event.state() == ShortcutState::Pressed);
                        return;
                    }
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    if shortcut == &alt_space {
                        let _ = app.emit("toggle-listening", ());
                    } else if shortcut == &alt_shift_r {
                        let _ = app.emit("trigger-recap", ());
                    }
                })
                .build(),
        )
        .manage(state.clone())
        .on_menu_event(|app, event| on_menu_event(app, event.id().as_ref()))
        .on_window_event(|window, event| {
            // ⌘W / the red button must never destroy the only window.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            audio_route::route_mic_away_from_bluetooth,
            audio_route::restore_mic_route,
            audio_route::duck_other_audio,
            get_settings,
            hermes_info,
            set_settings,
            
            list_models,
            provider_status,
            probe_setup,
            run_setup,
            voice_input,
            settings_defaults,
            stt_models,
            install_stt,
            accessibility_status,
            request_accessibility,
            fn_key_status,
            get_vocabulary,
            set_vocabulary,
            get_vocab_suggestions,
            resolve_vocab_suggestion,
            audio_done,
            set_pill_frame,
            wave_glass::set_wave_state,
            wave_glass::set_wave_audio,
            wave_glass::set_wave_style,
            rerun_setup,
            glass_info,
            interrupt,
            ui_state,
            move_pill,
            install_engine,
            kill_agents,
            recent_results,
            speak_pending_announcements,
            replay_last_result,
            replay_recap,
            get_version,
            check_update,
            open_url,
            licence_status,
            licence_activate,
            licence_clear,
        ])
        .setup(move |app| {
            println!("[vox] starting pid={}", std::process::id());

            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |ev| handle_activation_urls(&handle, ev.urls()));
                if let Ok(Some(urls)) = app.deep_link().get_current() {
                    handle_activation_urls(app.handle(), urls);
                }
                spawn_licence_refresh(app.handle().clone());
            }

            // Prompt for microphone access up front so the webview mic isn't a
            // silent stream (see request_microphone_access).
            #[cfg(target_os = "macos")]
            request_microphone_access();

            // A real Mac app: Dock icon, ⌘Tab entry, menu bar (⌘Q / ⌘W). The
            // pill still floats over every Space — that comes from the
            // non-activating NSPanel below, not from the activation policy.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);

            match build_menu(app.handle()) {
                Ok(menu) => {
                    let _ = app.set_menu(menu);
                }
                Err(e) => eprintln!("[vox] menu failed: {e}"),
            }
            if let Err(e) = build_tray(app.handle()) {
                eprintln!("[vox] tray icon failed: {e}");
            }

            let window = app.get_webview_window("main").expect("main window");
            let _ = window.set_visible_on_all_workspaces(true);

            // THE migration payoff: native blur clipped to the pill radius.
            #[cfg(target_os = "macos")]
            window_vibrancy::apply_vibrancy(
                &window,
                window_vibrancy::NSVisualEffectMaterial::HudWindow,
                Some(window_vibrancy::NSVisualEffectState::Active),
                Some(radius_for(BAR_H)),
            )
            .expect("apply_vibrancy failed");

            // Native window tuning, all in one main-thread block:
            //  - FullScreenAuxiliary so the bar shows over fullscreen Spaces
            //    (tauri's visible_on_all_workspaces only sets CanJoinAllSpaces)
            //  - NSStatusWindowLevel to float above app windows
            //  - re-raise the webview above the vibrancy view: apply_vibrancy
            //    inserts the NSVisualEffectView "below new siblings", but the
            //    webview is already attached, so the blur lands ON TOP of the
            //    page — content invisible and mouse events dead (the drag bug)
            #[cfg(target_os = "macos")]
            if let Ok(ptr) = window.ns_window() {
                use objc2::msg_send;
                use objc2::runtime::AnyObject;
                let ns_win = ptr as *mut AnyObject;
                unsafe {
                    // Turn the window into a non-activating NSPanel.
                    //
                    // This is what makes the pill follow you onto EVERY desktop,
                    // including another app's fullscreen Space. A plain NSWindow
                    // with canJoinAllSpaces is honoured on ordinary desktops but
                    // WindowServer refuses to composite it over a third-party
                    // fullscreen Space — the long-standing bug in TODOS.md. A
                    // non-activating panel is the shape overlay bars (Spotlight,
                    // Raycast) use, and it is allowed there.
                    //
                    // Swizzling the class of a live window is how tauri-nspanel
                    // does it too. Guarded: if NSPanel can't be found we simply
                    // keep the plain window rather than crash.
                    if let Some(panel_cls) = pill_panel_class() {
                        objc2::ffi::object_setClass(ns_win as *mut _, panel_cls);
                        // NSWindowStyleMaskNonactivatingPanel (1<<7) is only
                        // honoured by NSPanel — hence the class change first.
                        let mask: usize = msg_send![ns_win, styleMask];
                        let _: () = msg_send![ns_win, setStyleMask: mask | (1 << 7)];
                        let _: () = msg_send![ns_win, setFloatingPanel: true];
                        // Accessory apps "deactivate" constantly; without this
                        // the panel would vanish every time you click elsewhere.
                        let _: () = msg_send![ns_win, setHidesOnDeactivate: false];
                        println!("[vox] pill is a non-activating NSPanel");
                    }

                    // canJoinAllSpaces (1<<0) — present on every desktop
                    // ignoresCycle (1<<6) — never a ⌘-Tab / ⌘-` destination
                    // fullScreenAuxiliary (1<<8) — allowed over fullscreen Spaces
                    //
                    // NOT stationary (1<<4): that pins the window like the
                    // desktop picture, which is the opposite of following you.
                    let behavior: usize = (1 << 0) | (1 << 6) | (1 << 8);
                    let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
                    // NSPopUpMenuWindowLevel, not NSStatusWindowLevel (25):
                    // 25 sits at the same height as other apps' status windows,
                    // so activating one of those could bury the pill. 101 keeps
                    // it above them while staying below the screen saver and
                    // the lock screen.
                    let _: () = msg_send![ns_win, setLevel: PILL_WINDOW_LEVEL];
                    // Accessory-policy apps don't get their windows ordered
                    // front automatically — force it.
                    let _: () = msg_send![ns_win, orderFrontRegardless];
                    // Re-assert AFTER the class swizzle: setStyleMask on the
                    // freshly-converted panel can clear it, and losing it makes
                    // the pill undraggable.
                    let _: () = msg_send![ns_win, setMovable: true];

                    // Force the vibrancy material to render DARK.
                    //
                    // The grey cast wasn't the CSS tint — it was the
                    // NSVisualEffectView following the system appearance, so on
                    // a light desktop the blur itself came back light and no
                    // amount of lowering the CSS alpha could fix it (less alpha
                    // just showed MORE of the light blur). Pinning the window to
                    // the vibrant-dark appearance makes the material dark at the
                    // source, which is what lets the tint be thin AND the pill
                    // stay dark.
                    // Built through the runtime rather than pulling in
                    // objc2-foundation for one string.
                    if let (Some(str_cls), Some(app_cls)) = (
                        objc2::runtime::AnyClass::get(c"NSString"),
                        objc2::runtime::AnyClass::get(c"NSAppearance"),
                    ) {
                        let name: *mut objc2::runtime::AnyObject = msg_send![
                            str_cls,
                            stringWithUTF8String: c"NSAppearanceNameVibrantDark".as_ptr()
                        ];
                        let appearance: *mut objc2::runtime::AnyObject =
                            msg_send![app_cls, appearanceNamed: name];
                        if !appearance.is_null() {
                            let _: () = msg_send![ns_win, setAppearance: appearance];
                            println!("[vox] pill appearance pinned to vibrant dark");
                        }
                    }
                    // Dragging is driven from the renderer (the `move_pill`
                    // command), NOT by AppKit. A non-activating NSPanel never
                    // becomes key on click, so AppKit's background-drag loop
                    // doesn't engage — the pill became immovable the moment it
                    // was converted. Leaving this true as well would double
                    // every movement if AppKit ever did engage.
                    let _: () = msg_send![ns_win, setMovableByWindowBackground: false];
                    // (kept for reference) `data-tauri-drag-region`'s
                    // startDragging path is unreliable on a borderless status-
                    // level accessory window; AppKit's own background-drag is
                    // rock-solid and still lets clicks reach the webview
                    // controls (gear / selects).
                    let _: () = msg_send![ns_win, setMovableByWindowBackground: true];

                    let content: *mut AnyObject = msg_send![ns_win, contentView];
                    let subviews: *mut AnyObject = msg_send![content, subviews];
                    let count: usize = msg_send![subviews, count];
                    let mut views: Vec<(*mut AnyObject, String)> = Vec::with_capacity(count);
                    for i in 0..count {
                        let v: *mut AnyObject = msg_send![subviews, objectAtIndex: i];
                        let name = (*v).class().name().to_string_lossy().to_string();
                        views.push((v, name));
                    }
                    println!(
                        "[vox] view stack (bottom→top): {:?}",
                        views.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>()
                    );
                    for (v, name) in &views {
                        if name.contains("VisualEffect") {
                            // Detach the blur from the window size: it must
                            // stop filling the envelope and instead be framed
                            // (and animated) to the pill rect. Its corner radius
                            // (private setCornerRadius:, set by window-vibrancy)
                            // scales with the frame, so it stays pill-shaped.
                            PILL_BG_VIEW.store(*v as usize, Ordering::SeqCst);
                            FROSTED_VIEW.store(*v as usize, Ordering::SeqCst);
                            let _: () = msg_send![*v, setAutoresizingMask: 0usize];
                            let base = objc2_foundation::NSRect::new(
                                objc2_foundation::NSPoint::new(PILL_BASE.x, PILL_BASE.y),
                                objc2_foundation::NSSize::new(PILL_BASE.w, PILL_BASE.h),
                            );
                            let _: () = msg_send![*v, setFrame: base];
                            // Saved blur strength, also on the pre-macOS 26 path.
                            let b = app.state::<Arc<AppState>>().settings.lock().unwrap().glass_blur;
                            set_glass_blur(b);
                        }
                        if name.contains("WebView") {
                            // Re-adding an attached subview moves it to the top
                            // of the sibling stack — above the vibrancy view.
                            let _: () = msg_send![content, addSubview: *v];
                            println!("[vox] raised {name} above vibrancy view");
                            // The webview now covers the whole transparent
                            // envelope; the pill clip is CSS, not a layer mask.
                        }
                    }

                    // Liquid Glass (macOS 26+): swap the blur for a real
                    // NSGlassEffectView — refraction, specular rim, and the
                    // "clear" style that makes the idle water drop read as a
                    // bead of glass. Same frame/animation path as the blur;
                    // the old vibrancy view stays as the fallback, hidden.
                    let webview = views.iter().find(|(_, n)| n.contains("WebView")).map(|(v, _)| *v);
                    if let (Some(glass_cls), Some(webview)) =
                        (objc2::runtime::AnyClass::get(c"NSGlassEffectView"), webview)
                    {
                        let base = objc2_foundation::NSRect::new(
                            objc2_foundation::NSPoint::new(PILL_BASE.x, PILL_BASE.y),
                            objc2_foundation::NSSize::new(PILL_BASE.w, PILL_BASE.h),
                        );
                        let glass: *mut AnyObject = msg_send![glass_cls, alloc];
                        let glass: *mut AnyObject = msg_send![glass, initWithFrame: base];
                        if !glass.is_null() {
                            let _: () = msg_send![glass, setAutoresizingMask: 0usize];
                            let _: () = msg_send![glass, setCornerRadius: radius_for(BAR_H)];
                            // Adaptive appearance OFF. By default (2 = "on")
                            // the glass samples what's behind it and flips to a
                            // white or black wash when the backdrop goes very
                            // light or dark — the random "filters" over the
                            // pill. Private (_adaptiveAppearance: 0 automatic,
                            // 1 off, 2 on; read back via
                            // _adaptationDebugDescription on macOS 26), so
                            // guarded: unknown OS → keep the default.
                            let sel = objc2::runtime::Sel::register(c"set_adaptiveAppearance:");
                            let ok: bool = msg_send![glass, respondsToSelector: sel];
                            if ok {
                                let _: () = msg_send![glass, set_adaptiveAppearance: 1isize];
                            }
                            // NSWindowBelow = -1: under the page, above nothing.
                            let _: () = msg_send![
                                content,
                                addSubview: glass,
                                positioned: -1isize,
                                relativeTo: webview
                            ];
                            GLASS_VIEW.store(glass as usize, Ordering::SeqCst);
                            LIQUID_GLASS.store(true, Ordering::SeqCst);
                            // Both views exist; show the saved style (the
                            // other is hidden), with the saved blur.
                            let kind = app.state::<Arc<AppState>>().settings.lock().unwrap().glass_style.clone();
                            PILL_RADIUS_NOW.store(radius_for(BAR_H).to_bits(), Ordering::SeqCst);
                            set_glass_style_kind(&kind);
                            println!("[vox] pill background: {kind} (NSGlassEffectView available)");
                        }
                        let wave_style = app.state::<Arc<AppState>>().settings.lock().unwrap().wave_style.clone();
                        wave_glass::update_style(&wave_style);
                        if wave_glass::attach(app.handle(), content, webview) {
                            println!(
                                "[vox] dimensional spacetime refraction wave attached (style={})",
                                wave_glass::current_style().as_str()
                            );
                        }
                    }
                    PILL_RADIUS_NOW.store(radius_for(BAR_H).to_bits(), Ordering::SeqCst);
                }
            }

            position_bottom_center(&window);

            // Click-through poller. The envelope is mostly transparent; AppKit
            // would still swallow clicks there. Every 16ms, toggle
            // setIgnoresMouseEvents: by whether the cursor is inside the pill
            // hit rect, and tell the renderer about hover (CSS :hover is dead
            // while the window ignores events).
            #[cfg(target_os = "macos")]
            if let Ok(ptr) = window.ns_window() {
                let win_addr = ptr as usize;
                let win = window.clone();
                let ignoring = Arc::new(AtomicBool::new(false));
                let hovered = Arc::new(AtomicBool::new(false));
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_millis(16));
                    let (win2, ignoring, hovered) = (win.clone(), ignoring.clone(), hovered.clone());
                    let _ = win.run_on_main_thread(move || unsafe {
                        use objc2::msg_send;
                        use objc2::runtime::{AnyClass, AnyObject};
                        use objc2_foundation::{NSPoint, NSRect};
                        let ns_win = win_addr as *mut AnyObject;
                        // Native read: we're already on the main thread, no
                        // need for tauri's cross-thread getter round-trip.
                        let visible: bool = msg_send![ns_win, isVisible];
                        if !visible {
                            return;
                        }
                        let ev = AnyClass::get(c"NSEvent").unwrap();
                        let pt: NSPoint = msg_send![ev, mouseLocation];
                        let buttons: usize = msg_send![ev, pressedMouseButtons];
                        let fr: NSRect = msg_send![ns_win, frame];
                        // Corner radius follows the animating height (see
                        // sync_pill_radius) — a no-op once settled.
                        sync_pill_radius();
                        let h = current_hit_rect();
                        let (rx, ry) = (fr.origin.x + h.x, fr.origin.y + h.y);
                        let mut inside = h.w > 0.0
                            && h.h > 0.0
                            && pt.x >= rx
                            && pt.x <= rx + h.w
                            && pt.y >= ry
                            && pt.y <= ry + h.h;
                        // A drag/click in progress must never lose its events.
                        if buttons != 0 && !ignoring.load(Ordering::SeqCst) {
                            inside = true;
                        }
                        let want_ignore = !inside;
                        if ignoring.swap(want_ignore, Ordering::SeqCst) != want_ignore {
                            let _: () = msg_send![ns_win, setIgnoresMouseEvents: want_ignore];
                        }
                        if hovered.swap(inside, Ordering::SeqCst) != inside {
                            let _ = win2.emit("pill-hover", inside);
                        }
                    });
                });
            }

            if let Err(e) = app.global_shortcut().register(alt_space) {
                eprintln!("[vox] failed to register Alt+Space: {e}");
            }
            if let Err(e) = app.global_shortcut().register(alt_shift_r) {
                eprintln!("[vox] failed to register Alt+Shift+R: {e}");
            }
            // Dictation: Fn & co. through the event tap, ⌥⇧Space through the plugin.
            dictation::init(app.handle().clone(), state.clone());
            apply_dictation_key(app.handle(), &state.settings.lock().unwrap().dictation_key);
            hotkey::start();

            #[cfg(debug_assertions)]
            if std::env::var("VOX_DEVTOOLS").is_ok() {
                window.open_devtools();
            }

            // Accessory-policy apps sometimes fail to order their windows in
            // at launch — re-show shortly after startup.
            {
                let w = window.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = w.show();
                    // Fire the entrance at the exact moment the window becomes
                    // visible. Running it at page load instead would play it
                    // while the window is still hidden — i.e. not at all.
                    let _ = w.emit("pill-shown", ());
                });
            }

            // Keep the pill on top across app switches. Activating another app
            // can re-order the window stack, and an accessory-policy app gets
            // no activation callback to react to — so re-assert on a slow tick.
            // orderFrontRegardless does NOT activate the app or steal focus, so
            // this is invisible unless it's actually needed.
            #[cfg(target_os = "macos")]
            {
                let w = window.clone();
                let h = app.handle().clone();
                // Two msg_sends per tick, so this can be prompt without being
                // wasteful. Fast enough that a re-appearance is animated while
                // it still reads as an entrance.
                std::thread::spawn(move || {
                    let seen = Arc::new(std::sync::atomic::AtomicBool::new(true));
                    loop {
                    std::thread::sleep(Duration::from_millis(400));
                    let w2 = w.clone();
                    let h2 = h.clone();
                    let seen2 = seen.clone();
                    let _ = w.run_on_main_thread(move || {
                        if let Ok(ptr) = w2.ns_window() {
                            use objc2::msg_send;
                            use objc2::runtime::AnyObject;
                            let ns_win = ptr as *mut AnyObject;
                            unsafe {
                                // IDEMPOTENT: only touch the window when it has
                                // actually drifted. setLevel re-orders the
                                // window, and re-ordering mid-drag aborts
                                // AppKit's background-drag loop — so an
                                // unconditional re-assert every 2s made the pill
                                // impossible to move with the mouse.
                                let want: usize = (1 << 0) | (1 << 6) | (1 << 8);
                                let behavior: usize = msg_send![ns_win, collectionBehavior];
                                if behavior != want {
                                    let _: () = msg_send![ns_win, setCollectionBehavior: want];
                                }
                                let level: isize = msg_send![ns_win, level];
                                if level != PILL_WINDOW_LEVEL {
                                    let _: () = msg_send![ns_win, setLevel: PILL_WINDOW_LEVEL];
                                    let _: () = msg_send![ns_win, orderFrontRegardless];
                                }

                                // Entrance animation trigger.
                                //
                                // A true Space-change hook is
                                // NSWorkspaceActiveSpaceDidChangeNotification,
                                // which needs a block or a custom observer
                                // class. These two PUBLIC properties are what
                                // can be read cheaply by polling instead:
                                // occlusionState drops its visible bit while the
                                // pill's Space is off-screen, and isOnActiveSpace
                                // reports the same thing from the other side.
                                // Either edge back to "on screen" is the moment
                                // to play the entrance.
                                let occl: usize = msg_send![ns_win, occlusionState];
                                let on_active: bool = msg_send![ns_win, isOnActiveSpace];
                                let visible = (occl & (1 << 1)) != 0 && on_active;
                                let was = seen2.swap(visible, Ordering::SeqCst);
                                if visible && !was {
                                    let _ = h2.emit("pill-appear", ());
                                }
                            }
                        }
                    });
                    }
                });
            }

            // Heavy init (python probing, model loads) off the main thread.
            let st = state.clone();
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                ensure_registry(&st.active_project.lock().unwrap().clone());
                // The announcement drainer runs regardless of whether the
                // speech stack ever comes up: events still fire and the queue
                // just holds until there is a voice to say them with.
                announce::start_drainer(handle.clone(), st.clone());
                watch::start(handle.clone(), st.clone());
                hermes::start(handle.clone(), st.clone());

                // Dev affordance: drive a full turn (LLM → tool → agent →
                // announcement) without a microphone. The mic needs a signed
                // bundle, so this is the only way to exercise the loop from a
                // `tauri dev` run.
                if let Ok(script) = std::env::var("VOX_DEBUG_SAY") {
                    let (st2, h2) = (st.clone(), handle.clone());
                    std::thread::spawn(move || {
                        // "first turn || 30 || second turn" — the number is a
                        // pause in seconds, so a launch can be followed by a
                        // real follow-up question while the agent is still
                        // running. One-shot couldn't test that at all.
                        for part in script.split("||") {
                            let part = part.trim();
                            if part.is_empty() {
                                continue;
                            }
                            if let Ok(secs) = part.parse::<u64>() {
                                std::thread::sleep(Duration::from_secs(secs));
                                continue;
                            }
                            std::thread::sleep(Duration::from_secs(3));
                            println!("[vox] VOX_DEBUG_SAY: {part}");
                            let _ = h2.emit("transcript", part);
                            llm::ask_ollama(&h2, &st2, part);
                        }
                    });
                }
                daemons::init_paths(&st, &handle);
                if setup::probe().get("needsSetup").and_then(|v| v.as_bool()).unwrap_or(false) {
                    // Speech stack not installed yet — hold the daemons and ask
                    // the renderer to auto-install from the setup panel.
                    println!("[vox] local speech stack incomplete — awaiting in-app setup");
                    let _ = handle.emit("setup-needed", setup::probe());
                } else {
                    daemons::start_stt(&st);
                    daemons::start_tts(&st, handle.clone());
                    println!("[vox] ready — Option+Space to activate, Option+Shift+R for recap, Cmd+, (menu) opens the Settings window");
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building vox")
        .run(move |app, event| match event {
            // Dock icon clicked while the pill is hidden.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => show_pill(app),
            RunEvent::Exit => shutdown(app, &exit_state),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resting_state_is_completely_invisible_and_click_through() {
        assert_eq!(BAR_W, 0.0);
        assert_eq!(BAR_H, 0.0);
        assert_eq!(radius_for(BAR_H), 0.0);
        assert_eq!(PILL_BASE.w, 0.0);
        assert_eq!(PILL_BASE.h, 0.0);
        assert_eq!(current_hit_rect().w, 0.0);
        assert_eq!(current_hit_rect().h, 0.0);
    }

    #[test]
    fn renderer_uses_invisible_rest_and_pure_colorless_refractive_wave() {
        let html = include_str!("../../renderer/index.html");
        let wave = include_str!("../../renderer/wave.js");
        assert!(!html.contains("drop-glyph"));
        assert!(html.contains("id=\"refraction-wave\""));
        assert!(html.contains("src=\"wave.js\""));
        assert!(html.contains("const DROP_W = 0"));
        assert!(html.contains("const DROP_H = 0"));
        assert!(wave.contains("set_wave_state"));
        assert!(wave.contains("set_wave_audio"));
        // Strictly sober optical refraction: zero holographic/rainbow color generation.
        assert!(!wave.contains("spectral("));
        assert!(!wave.contains("hsla("));
        assert!(!wave.contains("uHueShift"));
    }

    #[test]
    fn old_drop_setting_is_ignored_and_not_listed_in_ui() {
        let mut v = serde_json::to_value(settings_defaults()).unwrap();
        v["drop_after_secs"] = json!(600);
        v["glass_transparency"] = json!(70);
        let old: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(old.glass_transparency, 70);
        let html = std::fs::read_to_string("../renderer/settings.html").unwrap();
        assert!(!html.contains("drop_after_secs"));
        let main = std::fs::read_to_string("../renderer/index.html").unwrap();
        assert!(!main.contains("drop_after_secs"));
    }

    #[test]
    fn default_stt_is_the_fast_engine_on_apple_silicon() {
        assert_eq!(default_stt_model_for(true), "parakeet-v3");
        assert_eq!(default_stt_model_for(false), "whisper-small");
        assert!(setup::STT_MODELS.iter().any(|(id, _, _)| *id == default_stt_model()));
    }

    #[test]
    fn blur_is_independent_from_tint() {
        let s = Settings::default();
        assert_eq!(s.glass_blur, 100);
        assert_eq!(blur_alpha(0), 0.0);
        assert_eq!(blur_alpha(50), 0.5);
        assert_eq!(blur_alpha(250), 1.0);
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("glass_blur").is_some() && v.get("glass_transparency").is_some());
    }

    #[test]
    fn glass_style_defaults_to_liquid_and_round_trips() {
        assert_eq!(Settings::default().glass_style, "liquid");
        let v = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(v.get("glass_style"), Some(&json!("liquid")));
        // Old settings.json without the key deserializes to the default.
        let old: Settings = serde_json::from_value(json!({})).unwrap_or_default();
        assert_eq!(old.glass_style, "liquid");
        let s = Settings {
            glass_style: "frosted".into(),
            ..Default::default()
        };
        let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.glass_style, "frosted");
    }

    #[test]
    fn glass_style_parsing_rejects_unknown_values() {
        assert_eq!(parse_glass_style(&json!({"glass_blur": 3})), "liquid");
        assert_eq!(parse_glass_style(&json!({"glass_style": "frosted"})), "frosted");
        assert_eq!(parse_glass_style(&json!({"glass_style": "Liquid"})), "liquid");
        assert_eq!(parse_glass_style(&json!({"glass_style": "neon"})), "liquid");
        assert_eq!(parse_glass_style(&json!({"glass_style": 4})), "liquid");
    }

    #[test]
    fn wave_style_defaults_to_lensing_and_round_trips() {
        assert_eq!(Settings::default().wave_style, "lensing");
        let v = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(v.get("wave_style"), Some(&json!("lensing")));
        let old: Settings = serde_json::from_value(json!({})).unwrap_or_default();
        assert_eq!(old.wave_style, "lensing");
        for style in ["lensing", "rift", "echelon", "tesseract", "torsion"] {
            let s = Settings {
                wave_style: style.into(),
                ..Default::default()
            };
            let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
            assert_eq!(back.wave_style, style);
        }
    }

    #[test]
    fn wave_style_parsing_supports_all_five_and_rejects_unknown() {
        assert_eq!(parse_wave_style(&json!({})), "lensing");
        assert_eq!(parse_wave_style(&json!({"wave_style": "rift"})), "rift");
        assert_eq!(parse_wave_style(&json!({"wave_style": "Echelon"})), "echelon");
        assert_eq!(parse_wave_style(&json!({"wave_style": "tesseract"})), "tesseract");
        assert_eq!(parse_wave_style(&json!({"wave_style": "torsion"})), "torsion");
        assert_eq!(parse_wave_style(&json!({"wave_style": "droplet"})), "lensing");
        assert_eq!(parse_wave_style(&json!({"wave_style": 42})), "lensing");
    }

    #[test]
    fn glass_blur_parsing_handles_legacy_and_out_of_range() {
        // Old settings.json without the key → default (full blur).
        assert_eq!(parse_glass_blur(&json!({"glass_transparency": 10})), 100);
        assert_eq!(parse_glass_blur(&json!({"glass_blur": 0})), 0);
        assert_eq!(parse_glass_blur(&json!({"glass_blur": 35})), 35);
        assert_eq!(parse_glass_blur(&json!({"glass_blur": 900})), 100);
        assert_eq!(parse_glass_blur(&json!({"glass_blur": "x"})), 100);
    }

    #[test]
    fn settings_window_is_a_distinct_page() {
        assert_ne!(SETTINGS_LABEL, "main");
        assert!(std::path::Path::new("../renderer")
            .join(SETTINGS_PAGE)
            .exists());
    }

    #[test]
    fn capability_covers_the_settings_window() {
        let cap = include_str!("../capabilities/default.json");
        assert!(cap.contains(&format!("\"{SETTINGS_LABEL}\"")));
    }

    #[test]
    fn bar_no_longer_hosts_settings() {
        let bar = include_str!("../../renderer/index.html");
        for gone in [
            "id=\"gear\"",
            "id=\"settings\"",
            "settings-open",
            "SIZE_SETTINGS",
            "toggle-settings",
        ] {
            assert!(!bar.contains(gone), "bar still contains {gone}");
        }
        assert!(bar.contains(SETTINGS_CHANGED_EVENT));
    }

    #[test]
    fn settings_page_has_every_group_and_i18n_key() {
        let page = include_str!("../../renderer/settings.html");
        let shared = include_str!("../../renderer/shared.js");
        for tab in ["dictation", "voice", "brain", "agents", "about"] {
            assert!(
                page.contains(&format!("data-tab=\"{tab}\"")),
                "missing tab {tab}"
            );
        }
        // Every L.<key> used by the page exists in both languages.
        let fr = shared.find("  fr: {").unwrap();
        let en = shared.find("  en: {").unwrap();
        let (fr_t, en_t) = (&shared[fr..en], &shared[en..]);
        let mut rest = page;
        while let Some(i) = rest.find("L.") {
            rest = &rest[i + 2..];
            let key: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
            if key.is_empty() {
                continue;
            }
            assert!(fr_t.contains(&format!("{key}:")), "FR missing {key}");
            assert!(en_t.contains(&format!("{key}:")), "EN missing {key}");
        }
    }
}
