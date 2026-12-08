#!/usr/bin/env python3
"""
Vox TTS daemon — Voxtral TTS (Mistral, 4B) via MLX (Apple Silicon). Opt-in.

Protocol (stdin/stdout, line-based):
  IN:  <output_wav_path>\t<text>\n
  OUT: ok:<output_wav_path>\n   on success
       error:<reason>\n          on failure
Writes "ready\n" to stdout once the model is loaded AND warmed.

Shares ~/.vox/venv-qwen with Qwen3-TTS: both run on mlx-audio, Voxtral only
adds `mistral-common[audio]` for its tekken tokenizer. Weights are CC BY-NC 4.0
— fine for personal use, not for anything sold.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
try:
    from vox_tts_common import protocol_stdout, log, serve, LANG
except ImportError as e:
    print(f"error:missing dependency: vox_tts_common ({e})", flush=True)
    sys.exit(1)

# Claim stdout BEFORE importing mlx_audio (loader banners would desync the protocol).
respond = protocol_stdout()

os.environ.setdefault("HF_HUB_DISABLE_PROGRESS_BARS", "1")
os.environ.setdefault("HF_HUB_DISABLE_TELEMETRY", "1")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")

try:
    import numpy as np
    import soundfile as sf
    from mlx_audio.tts.utils import load_model
except ImportError as e:
    respond(f"error:missing dependency: {e}")
    sys.exit(1)

MODEL = os.environ.get("VOX_VOXTRAL_MODEL", "mlx-community/Voxtral-4B-TTS-2603-mlx-4bit")
# Presets shipped with the checkpoint: fr_female / fr_male, and for English
# casual_*, cheerful_female, neutral_*.
VOICE = os.environ.get("VOX_VOXTRAL_VOICE") or ("fr_female" if LANG == "fr" else "casual_female")
TEMP = float(os.environ.get("VOX_VOXTRAL_TEMPERATURE", "0.7"))
MAX_TOK = int(os.environ.get("VOX_VOXTRAL_MAX_TOKENS", "2048"))
# Under the Rust side's 15s request timeout, so a runaway generation returns a
# clean error (→ `say` for that sentence) instead of 15 s of silence.
BUDGET_S = float(os.environ.get("VOX_VOXTRAL_BUDGET_S", "12"))
BENCH = os.environ.get("VOX_TTS_BENCH", "") == "1"

try:
    t0 = time.perf_counter()
    model = load_model(MODEL)
    SR = int(getattr(model, "sample_rate", 24000) or 24000)
    log(f"loaded {MODEL} in {(time.perf_counter() - t0) * 1000:.0f}ms voice={VOICE} sr={SR}")
except Exception as e:
    respond(f"error:failed to load model: {e}")
    sys.exit(1)


def _render(text, budget_s):
    t0 = time.perf_counter()
    chunks, ttfa, sr = [], None, SR
    for r in model.generate(text=text, voice=VOICE, temperature=TEMP,
                            max_tokens=MAX_TOK, verbose=False):
        if ttfa is None:
            ttfa = (time.perf_counter() - t0) * 1000
        sr = int(getattr(r, "sample_rate", sr) or sr)
        chunks.append(np.asarray(r.audio, dtype=np.float32).reshape(-1))
        if time.perf_counter() - t0 > budget_s:
            raise TimeoutError(f"synthesis budget {budget_s:.0f}s exceeded")
    if not chunks:
        raise RuntimeError("empty audio")
    return np.concatenate(chunks), sr, (ttfa or 0.0)


def synth(out_path, text):
    t0 = time.perf_counter()
    audio, sr, ttfa = _render(text, BUDGET_S)
    sf.write(out_path, audio, sr)
    if BENCH:
        total = (time.perf_counter() - t0) * 1000
        dur = len(audio) / float(sr)
        log(f"bench engine=voxtral chars={len(text)} synth_ms={total:.0f} "
            f"ttfa_ms={ttfa:.0f} audio_s={dur:.2f} rtf={total / 1000.0 / max(dur, 1e-6):.3f}")


# Warm up before "ready": the first generate() pays MLX graph compilation.
try:
    t0 = time.perf_counter()
    _render("Bonjour." if LANG == "fr" else "Hello.", 60)
    log(f"warmup {(time.perf_counter() - t0) * 1000:.0f}ms")
except Exception as e:
    log(f"warmup failed (non-fatal): {e}")

respond("ready")
serve(synth, respond)
