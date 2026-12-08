//! First-run setup: probe the local speech stack (Python, venv, STT engine,
//! Kokoro, Piper, voices) and auto-install what's missing into `~/.vox/venv`
//! with progress streamed to the renderer. No separate install script needed.
//!
//! System tools (ffmpeg, espeak-ng, Ollama) can't be bundled — they're probed
//! and surfaced in the setup panel with a brew hint.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use crate::{home, AppState};

pub const VENV_DIR: &str = ".vox/venv";
/// Qwen3-TTS gets its OWN virtualenv. The point is isolation: this is an engine
/// under evaluation, and a failed experiment must not be able to disturb the
/// Kokoro/Piper install it is being compared against. (mlx-audio also pins
/// `transformers>=5.14` and `huggingface_hub>=1.0`, which pip would happily
/// resolve underneath Kokoro.)
pub const QWEN_VENV_DIR: &str = ".vox/venv-qwen";
const QWEN_PIP_DEPS: &[&str] = &["mlx-audio>=0.4.7", "soundfile", "num2words"];
pub const QWEN_MODEL_ID: &str = "mlx-community/Qwen3-TTS-12Hz-0.6B-CustomVoice-4bit";

pub fn qwen_python() -> PathBuf {
    home().join(QWEN_VENV_DIR).join("bin/python")
}

/// Voxtral (Mistral, 4B, CC BY-NC) rides the Qwen venv: same mlx-audio, plus
/// mistral-common for its tekken tokenizer.
const VOXTRAL_PIP_DEPS: &[&str] = &["mlx-audio>=0.6.8", "mistral-common[audio]", "soundfile", "num2words"];
pub const VOXTRAL_MODEL_ID: &str = "mlx-community/Voxtral-4B-TTS-2603-mlx-4bit";

/// Kyutai TTS 1.6B (en/fr) runs on moshi-mlx, which pins its own mlx — so it
/// gets its own venv rather than fighting mlx-audio's.
pub const KYUTAI_VENV_DIR: &str = ".vox/venv-kyutai";
const KYUTAI_PIP_DEPS: &[&str] = &["moshi_mlx>=0.3.0", "soundfile", "num2words"];
pub const KYUTAI_MODEL_ID: &str = "kyutai/tts-1.6b-en_fr";

fn hf_cached(model_id: &str) -> bool {
    home()
        .join(".vox/hf/hub")
        .join(format!("models--{}", model_id.replace('/', "--")))
        .join("snapshots")
        .exists()
}
const PIP_DEPS: &[&str] = &["parakeet-mlx", "numpy", "soundfile", "kokoro", "piper-tts", "num2words"];
const PIPER_BASE: &str = "fr_FR-siwis-medium";
const PIPER_URL: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx";

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.is_file()
        && p.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

pub fn venv_python() -> PathBuf {
    home().join(".vox/venv/bin/python")
}

fn comp(ok: bool, detail: impl Into<String>) -> Value {
    json!({ "ok": ok, "detail": detail.into() })
}

/// Locate a system Python 3.11+ (needed to create the venv).
/// Lowest supported Python for the speech stack.
const PY_MIN: (u32, u32) = (3, 11);
/// First version that BREAKS it. `kokoro` requires `<3.13`, and it pulls in
/// spacy -> thinc -> blis, none of which publish wheels for 3.13+ — pip then
/// tries to compile Cython and the whole install dies. Measured, not assumed.
const PY_BREAKS_AT: (u32, u32) = (3, 13);

fn py_version(p: &std::path::Path) -> Option<(u32, u32)> {
    let out = Command::new(p)
        .args(["-c", "import sys; v=sys.version_info; print('%d.%d' % (v[0], v[1]))"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let mut parts = s.trim().split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// A Python the speech stack can actually install into.
///
/// Two passes, and the order matters more than it looks. Searching newest-first
/// picked 3.14 on a stock Homebrew Mac and the install failed outright; the
/// known-good window is preferred instead, and a too-new interpreter is only
/// used as a last resort, with a warning, so the user gets *something* rather
/// than a hard stop.
pub fn find_python() -> Option<PathBuf> {
    let names = ["python3.12", "python3.11", "python3.13", "python3.14", "python3"];
    let mut fallback: Option<(PathBuf, (u32, u32))> = None;

    for name in names {
        for p in crate::daemons::find_bins(name, &[]) {
            let Some(v) = py_version(&p) else { continue };
            if v < PY_MIN {
                continue;
            }
            if v < PY_BREAKS_AT {
                return Some(p);
            }
            if fallback.is_none() {
                fallback = Some((p, v));
            }
        }
    }

    if let Some((p, v)) = fallback {
        eprintln!(
            "[vox] only Python {}.{} found; the speech stack wants {}.{}-{}.{} \
             and may fail to build",
            v.0, v.1, PY_MIN.0, PY_MIN.1, PY_BREAKS_AT.0, PY_BREAKS_AT.1 - 1
        );
        return Some(p);
    }
    None
}

/// Check a module is importable in the given interpreter WITHOUT importing it
/// (find_spec is fast — `import whisper` itself takes seconds).
fn venv_has(py: &Path, module: &str) -> bool {
    let code = format!(
        "import importlib.util,sys; sys.exit(0 if importlib.util.find_spec('{module}') else 1)"
    );
    Command::new(py)
        .args(["-c", &code])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

// ── Probe ────────────────────────────────────────────────────────────────────

/// Report the health of every component Vox needs. The renderer renders this
/// as a chip grid; `needsSetup` drives whether the install button is relevant.
pub fn probe() -> Value {
    let h = home();
    let venv_py = venv_python();
    let has_venv = is_executable(&venv_py);
    let stt_id = crate::persisted_stt_model();
    let stt_mod = stt_spec(&stt_id).map(|s| s.0).unwrap_or("parakeet_mlx");
    let whisper = has_venv && venv_has(&venv_py, stt_mod);
    let kokoro = has_venv && venv_has(&venv_py, "kokoro");
    let piper = has_venv && venv_has(&venv_py, "piper");
    let py = find_python();
    let voice = h.join(".vox/voices").join(format!("{PIPER_BASE}.onnx"));

    let need = |s: &str| s.to_string();
    let ffmpeg = crate::daemons::find_bin("ffmpeg", &[]).is_some();
    let espeak = crate::daemons::find_bin("espeak-ng", &[]).is_some();
    let ollama = crate::daemons::find_bin("ollama", &[]).is_some();
    let qwen_py = qwen_python();
    let qwen = is_executable(&qwen_py) && venv_has(&qwen_py, "mlx_audio");
    let qwen_weights = h
        .join(".vox/hf/hub")
        .join(format!("models--{}", QWEN_MODEL_ID.replace('/', "--")))
        .exists();
    let voxtral = qwen && venv_has(&qwen_py, "mistral_common");
    let voxtral_weights = hf_cached(VOXTRAL_MODEL_ID);
    let kyutai_py = home().join(KYUTAI_VENV_DIR).join("bin/python");
    let kyutai = is_executable(&kyutai_py) && venv_has(&kyutai_py, "moshi_mlx");
    let kyutai_weights = hf_cached(KYUTAI_MODEL_ID);

    json!({
        "components": {
            "python": comp(py.is_some(), py.map(|p| p.display().to_string()).unwrap_or_else(|| need("brew install python@3.11"))),
            "ffmpeg": comp(ffmpeg, if ffmpeg { need("ok") } else { need("brew install ffmpeg") }),
            "espeakNg": comp(espeak, if espeak { need("ok") } else { need("brew install espeak-ng") }),
            "ollama": comp(ollama, if ollama { need("ok") } else { need("brew install ollama") }),
            "venv": comp(has_venv, venv_py.display().to_string()),
            "whisper": comp(whisper, need(stt_spec(&stt_id).map(|s| s.1).unwrap_or("parakeet-mlx"))),
            "kokoro": comp(kokoro, need("kokoro")),
            "piper": comp(piper, need("piper-tts")),
            "piperVoice": comp(voice.exists(), voice.display().to_string()),
            "qwen3": comp(qwen, if qwen { need("mlx-audio") } else { need("optionnel — moteur en test") }),
            "qwen3Model": comp(qwen_weights, if qwen_weights { need("ok") } else { need("~1,7 Go") }),
            "voxtral": comp(voxtral, if voxtral { need("mlx-audio") } else { need("optionnel — Mistral, FR") }),
            "voxtralModel": comp(voxtral_weights, if voxtral_weights { need("ok") } else { need("~2,4 Go") }),
            "kyutai": comp(kyutai, if kyutai { need("moshi-mlx") } else { need("optionnel — Kyutai, FR") }),
            "kyutaiModel": comp(kyutai_weights, if kyutai_weights { need("ok") } else { need("~4 Go") }),
        },
        // Qwen deliberately does NOT gate this. Anything ANDed here becomes
        // mandatory and re-triggers the installer at every launch; an optional
        // engine under evaluation must never do that.
        "needsSetup": !(whisper && kokoro && piper),
        "qwenReady": qwen && qwen_weights,
        "voxtralReady": voxtral && voxtral_weights,
        "kyutaiReady": kyutai && kyutai_weights,
    })
}

// ── Progress streaming ───────────────────────────────────────────────────────

static ANSI_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());

fn clean_line(line: &str) -> Option<String> {
    let s = ANSI_RE.replace_all(line, "").to_string().replace('\r', "");
    let s = s.trim().to_string();
    if s.is_empty() {
        return None;
    }
    Some(s.chars().take(200).collect())
}

/// Progress goes to the setup panel AND to stdout.
///
/// It used to be renderer-only, which made first-run install the one flow in
/// the app with no trace in the logs: if it failed — or never started — there
/// was nothing to look at. That is exactly the flow a brand-new user hits.
pub fn emit_log(app: &AppHandle, tag: &str, line: &str) {
    if let Some(s) = clean_line(line) {
        println!("[setup:{tag}] {s}");
    let _ = app.emit("setup-log", json!({ "tag": tag, "line": s }));
    }
}

fn stream_lines(child: &mut std::process::Child, app: &AppHandle, tag: &'static str) {
    if let Some(out) = child.stdout.take() {
        let handle = app.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                emit_log(&handle, tag, &line);
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let handle = app.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                emit_log(&handle, tag, &line);
            }
        });
    }
}

fn run_quiet(py: &Path, args: &[&str], tag: &'static str, app: &AppHandle) -> Result<(), String> {
    let mut child = Command::new(py)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    stream_lines(&mut child, app, tag);
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{tag} exited with {status}"))
    }
}

fn download(app: &AppHandle, url: &str, dest: &Path) -> Result<(), String> {
    let resp = ureq::get(url)
        .set("User-Agent", "vox-setup")
        .timeout(Duration::from_secs(600))
        .call()
        .map_err(|e| format!("{url}: {e}"))?;
    let total: u64 = resp
        .header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let part = dest.with_extension("part");
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 32768];
    let mut done: u64 = 0;
    let mut last_pct: u32 = 0;
    let mut reader = resp.into_reader();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 {
            let pct = ((done as f64 / total as f64) * 100.0) as u32;
            if pct - last_pct >= 5 {
                last_pct = pct;
                emit_log(app, "voice", &format!("… {pct}%"));
            }
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    std::fs::rename(&part, dest).map_err(|e| e.to_string())?;
    emit_log(app, "voice", "Voix téléchargée ✓");
    Ok(())
}

// ── Run setup ────────────────────────────────────────────────────────────────

/// Create `~/.vox/venv`, pip-install Parakeet/Kokoro/Piper, and fetch the Piper
/// French voice model. Idempotent — safe to re-run; missing pieces only.
/// Streams progress to the renderer through `setup-log` events.
pub fn run_setup(app: &AppHandle, _state: &Arc<AppState>) -> Result<Value, String> {
    println!("[vox] run_setup invoked");
    let h = home();
    let vox = h.join(".vox");
    let venv = vox.join("venv");
    let venv_py = venv.join("bin/python");

    emit_log(app, "setup", "Démarrage de l'installation…");

    let py = find_python().ok_or_else(|| {
        emit_log(
            app,
            "setup",
            "Python 3.12 introuvable — installe-le puis relance : brew install python@3.12",
        );
        "Python 3.11+ not found".to_string()
    })?;
    emit_log(app, "setup", &format!("Python : {}", py.display()));

    std::fs::create_dir_all(&vox).map_err(|e| e.to_string())?;

    if !is_executable(&venv_py) {
        emit_log(app, "setup", "Création de l'environnement virtuel…");
        run_quiet(&py, &["-m", "venv", venv.to_str().unwrap_or_default()], "venv", app)
            .map_err(|e| {
                emit_log(app, "setup", &format!("Échec de création du venv : {e}"));
                e
            })?;
    }

    emit_log(app, "setup", "Mise à jour de pip…");
    run_quiet(
        &venv_py,
        &[
            "-m",
            "pip",
            "install",
            "--upgrade",
            "pip",
            "--disable-pip-version-check",
            "--no-input",
            "--progress-bar",
            "off",
        ],
        "pip",
        app,
    )
    .map_err(|e| {
        emit_log(app, "setup", &format!("Échec de pip : {e}"));
        e
    })?;

    emit_log(app, "setup", "Installation de Parakeet, Kokoro et Piper (quelques minutes)…");
    run_quiet(
        &venv_py,
        &[
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--no-input",
            "--progress-bar",
            "off",
        ]
        .into_iter()
        .chain(PIP_DEPS.iter().copied())
        .collect::<Vec<_>>(),
        "pip",
        app,
    )
    .map_err(|e| {
        emit_log(app, "setup", &format!("Échec d'installation des dépendances : {e}"));
        e
    })?;

    // Piper French voice (the .onnx + sidecar config). Kokoro pulls its own
    // voices on first load; the STT model is downloaded on first daemon start.
    let voices = vox.join("voices");
    std::fs::create_dir_all(&voices).map_err(|e| e.to_string())?;
    let onnx = voices.join(format!("{PIPER_BASE}.onnx"));
    let js = voices.join(format!("{PIPER_BASE}.onnx.json"));
    if !onnx.exists() {
        emit_log(app, "voice", "Téléchargement de la voix Piper (63 Mo)…");
        download(app, PIPER_URL, &onnx).map_err(|e| {
            emit_log(app, "voice", &format!("Échec du téléchargement : {e}"));
            e
        })?;
    }
    if !js.exists() {
        download(app, &format!("{PIPER_URL}.json"), &js).map_err(|e| {
            emit_log(app, "voice", &format!("Échec du téléchargement : {e}"));
            e
        })?;
    }

    emit_log(app, "setup", "Installation terminée ✓");
    Ok(probe())
}

// ── Optional engines ─────────────────────────────────────────────────────────

/// Install Qwen3-TTS into its own virtualenv, then pull the weights.
///
/// Kept entirely separate from `run_setup`: this is opt-in, it must never gate
/// launch, and it must not be able to disturb the working speech stack.
pub fn install_qwen(app: &AppHandle) -> Result<Value, String> {
    install_optional(app, OptionalEngine {
        tag: "qwen",
        label: "Qwen3-TTS",
        venv_dir: QWEN_VENV_DIR,
        deps: QWEN_PIP_DEPS,
        size: "~1,7 Go",
        // Loading the model IS the download — which also proves the checkpoint
        // actually loads on this machine before it can ever be selected.
        load: "import sys; from mlx_audio.tts.utils import load_model; \
               load_model(sys.argv[1]); print('loaded', file=sys.stderr)",
        model_id: QWEN_MODEL_ID,
    })
}

/// Voxtral TTS (Mistral). Shares the Qwen venv — see `VOXTRAL_PIP_DEPS`.
pub fn install_voxtral(app: &AppHandle) -> Result<Value, String> {
    install_optional(app, OptionalEngine {
        tag: "voxtral",
        label: "Voxtral TTS",
        venv_dir: QWEN_VENV_DIR,
        deps: VOXTRAL_PIP_DEPS,
        size: "~2,4 Go",
        load: "import sys; from mlx_audio.tts.utils import load_model; \
               load_model(sys.argv[1]); print('loaded', file=sys.stderr)",
        model_id: VOXTRAL_MODEL_ID,
    })
}

/// Kyutai TTS 1.6B (en/fr), in its own venv.
pub fn install_kyutai(app: &AppHandle) -> Result<Value, String> {
    install_optional(app, OptionalEngine {
        tag: "kyutai",
        label: "Kyutai TTS",
        venv_dir: KYUTAI_VENV_DIR,
        deps: KYUTAI_PIP_DEPS,
        size: "~4 Go",
        // config + LM + Mimi + tokenizer, then the two French voice embeddings.
        load: "import sys, json; from huggingface_hub import hf_hub_download as g; r=sys.argv[1]; \
               c=json.load(open(g(r,'config.json'))); \
               [g(r,c[k]) for k in ('mimi_name','tokenizer_name')]; g(r,c.get('moshi_name','model.safetensors')); \
               sig='.%s@%s.safetensors' % (c['model_id']['sig'], c['model_id']['epoch']); \
               [g('kyutai/tts-voices', 'unmute-prod-website/'+v+sig) for v in ('developpeuse-3.wav','fabieng-enhanced-v2.wav','default_voice.wav')]; \
               print('loaded', file=sys.stderr)",
        model_id: KYUTAI_MODEL_ID,
    })
}

struct OptionalEngine {
    tag: &'static str,
    label: &'static str,
    venv_dir: &'static str,
    deps: &'static [&'static str],
    size: &'static str,
    /// Python snippet run with the model id as argv[1]; must download weights.
    load: &'static str,
    model_id: &'static str,
}

fn install_optional(app: &AppHandle, e: OptionalEngine) -> Result<Value, String> {
    let tag = e.tag;
    let venv = home().join(e.venv_dir);
    let venv_py = venv.join("bin/python");
    emit_log(app, tag, &format!("Installation du moteur {} (environnement séparé)…", e.label));

    let py = find_python().ok_or_else(|| {
        "Python 3.11+ introuvable — installe-le (brew install python@3.11)".to_string()
    })?;
    if !is_executable(&venv_py) {
        emit_log(app, tag, &format!("Création de ~/{}…", e.venv_dir));
        run_quiet(&py, &["-m", "venv", &venv.to_string_lossy()], tag, app)?;
    }
    run_quiet(
        &venv_py,
        &["-m", "pip", "install", "--upgrade", "pip", "--disable-pip-version-check",
          "--no-input", "--progress-bar", "off"],
        tag,
        app,
    )?;

    emit_log(app, tag, "Installation des dépendances (quelques minutes)…");
    let args: Vec<&str> = ["-m", "pip", "install", "--disable-pip-version-check",
                           "--no-input", "--progress-bar", "off"]
        .into_iter()
        .chain(e.deps.iter().copied())
        .collect();
    run_quiet(&venv_py, &args, tag, app)?;

    emit_log(app, tag, &format!("Téléchargement du modèle {} ({})…", e.label, e.size));
    let mut child = Command::new(&venv_py)
        .args(["-c", e.load, e.model_id])
        .env("HF_HOME", home().join(".vox/hf"))
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    stream_lines(&mut child, app, tag);
    if !child.wait().map_err(|err| err.to_string())?.success() {
        return Err(format!("le téléchargement du modèle {} a échoué", e.label));
    }

    emit_log(app, tag, &format!("{} prêt ✓", e.label));
    Ok(probe())
}

// ── Speech-to-text engines ───────────────────────────────────────────────────

/// (id, label, detail) for every STT engine `vox_stt.py` can run
/// (`VOX_STT_MODEL`). Sizes are the on-disk download.
pub const STT_MODELS: &[(&str, &str, &str)] = &[
    ("parakeet-v3", "Parakeet v3", "défaut · très rapide · ~2,3 Go"),
    ("whisper-large-v3-turbo", "Whisper large-v3 turbo", "précis · ~1,5 Go"),
    ("whisper-small", "Whisper small", "léger · ~0,5 Go"),
];

/// (python module, pip package, python snippet that loads/downloads the weights)
pub(crate) fn stt_spec(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match id {
        "whisper-small" => Some(("whisper", "openai-whisper",
            "import whisper; whisper.load_model('small'); print('loaded')")),
        "whisper-large-v3-turbo" => Some(("mlx_whisper", "mlx-whisper",
            "from huggingface_hub import snapshot_download as d; \
             d('mlx-community/whisper-large-v3-turbo'); print('loaded')")),
        "parakeet-v3" => Some(("parakeet_mlx", "parakeet-mlx",
            "from parakeet_mlx import from_pretrained as f; \
             f('mlx-community/parakeet-tdt-0.6b-v3'); print('loaded')")),
        _ => None,
    }
}

/// Is the engine's python package present in the shared venv? (Weights are
/// fetched by `install_stt`; the daemon would also pull them on first load.)
pub fn stt_installed(id: &str) -> bool {
    let py = venv_python();
    match stt_spec(id) {
        Some((module, _, _)) => is_executable(&py) && venv_has(&py, module),
        None => false,
    }
}

/// Install an STT engine into the shared `~/.vox/venv` and pre-download its
/// weights so the first dictation doesn't stall on a multi-GB transfer.
pub fn install_stt(app: &AppHandle, id: &str) -> Result<Value, String> {
    let (_, pkg, load_code) = stt_spec(id).ok_or_else(|| format!("modèle STT inconnu : {id}"))?;
    let venv_py = venv_python();
    if !is_executable(&venv_py) {
        return Err("environnement Python Vox introuvable — lance d'abord l'installation".into());
    }
    emit_log(app, "stt", &format!("Installation du moteur {id}…"));
    run_quiet(
        &venv_py,
        &["-m", "pip", "install", "--disable-pip-version-check", "--no-input",
          "--progress-bar", "off", pkg],
        "stt",
        app,
    )?;

    // Loading the model IS the download — and proves it works on this machine.
    // Same HF_HOME as the daemon so the cache is shared.
    emit_log(app, "stt", "Téléchargement du modèle…");
    let mut child = Command::new(&venv_py)
        .args(["-c", load_code])
        .env("HF_HOME", home().join(".vox/hf"))
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    stream_lines(&mut child, app, "stt");
    if !child.wait().map_err(|e| e.to_string())?.success() {
        return Err(format!("le téléchargement du modèle {id} a échoué"));
    }

    emit_log(app, "stt", &format!("{id} prêt ✓"));
    Ok(json!({ "ok": true, "model": id }))
}

#[cfg(test)]
mod stt_tests {
    use super::*;

    #[test]
    fn stt_spec_covers_every_listed_model() {
        for (id, _, _) in STT_MODELS {
            assert!(stt_spec(id).is_some(), "{id}");
        }
        assert!(stt_spec("nope").is_none());
    }

    #[test]
    fn default_install_has_parakeet_not_openai_whisper() {
        assert!(PIP_DEPS.contains(&"parakeet-mlx"));
        assert!(!PIP_DEPS.contains(&"openai-whisper"));
        assert_eq!(stt_spec("parakeet-v3").unwrap().0, "parakeet_mlx");
    }
}
