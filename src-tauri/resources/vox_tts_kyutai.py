#!/usr/bin/env python3
"""
Vox TTS daemon — Kyutai TTS 1.6B (en/fr) via moshi-mlx (Apple Silicon). Opt-in.

Protocol (stdin/stdout, line-based):
  IN:  <output_wav_path>\t<text>\n
  OUT: ok:<output_wav_path>\n   on success
       error:<reason>\n          on failure
Writes "ready\n" to stdout once the model is loaded AND warmed.

Lives in its own virtualenv (~/.vox/venv-kyutai): moshi-mlx pins its own mlx,
which must not fight mlx-audio's in venv-qwen.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
try:
    from vox_tts_common import protocol_stdout, log, serve, LANG
except ImportError as e:
    print(f"error:missing dependency: vox_tts_common ({e})", flush=True)
    sys.exit(1)

# Claim stdout BEFORE importing moshi_mlx: its loaders print to stdout.
respond = protocol_stdout()

os.environ.setdefault("HF_HUB_DISABLE_PROGRESS_BARS", "1")
os.environ.setdefault("HF_HUB_DISABLE_TELEMETRY", "1")

try:
    import numpy as np
    import mlx.core as mx
    import mlx.nn as nn
    import sentencepiece
    import soundfile as sf
    from moshi_mlx import models
    from moshi_mlx.utils.loaders import hf_get
    from moshi_mlx.models.tts import TTSModel, DEFAULT_DSM_TTS_REPO, DEFAULT_DSM_TTS_VOICE_REPO
except ImportError as e:
    respond(f"error:missing dependency: {e}")
    sys.exit(1)

REPO = os.environ.get("VOX_KYUTAI_MODEL", DEFAULT_DSM_TTS_REPO)
VOICE_REPO = os.environ.get("VOX_KYUTAI_VOICE_REPO", DEFAULT_DSM_TTS_VOICE_REPO)
# Paths inside kyutai/tts-voices. developpeuse-3 / fabieng-enhanced-v2 are the
# French voices of Kyutai's own Unmute demo.
VOICE = os.environ.get("VOX_KYUTAI_VOICE") or (
    "unmute-prod-website/developpeuse-3.wav" if LANG == "fr"
    else "unmute-prod-website/default_voice.wav")
QUANTIZE = int(os.environ.get("VOX_KYUTAI_QUANTIZE", "8"))  # 0 = bf16
TEMP = float(os.environ.get("VOX_KYUTAI_TEMPERATURE", "0.6"))
CFG = float(os.environ.get("VOX_KYUTAI_CFG", "2.0"))
# >0 slows speech down, <0 speeds it up (range -2..2).
PADDING_BONUS = float(os.environ.get("VOX_KYUTAI_PADDING_BONUS", "0"))
BENCH = os.environ.get("VOX_TTS_BENCH", "") == "1"

try:
    t0 = time.perf_counter()
    mx.random.seed(299792458)
    with open(hf_get(hf_get("config.json", REPO)), "r") as f:
        raw_config = json.load(f)
    lm_config = models.LmConfig.from_config_dict(raw_config)
    lm = models.Lm(lm_config)
    lm.set_dtype(mx.bfloat16)
    lm.load_pytorch_weights(
        str(hf_get(hf_get(raw_config.get("moshi_name", "model.safetensors"), REPO))),
        lm_config, strict=True)
    if QUANTIZE:
        nn.quantize(lm.depformer, bits=QUANTIZE)
        for layer in lm.transformer.layers:
            nn.quantize(layer.self_attn, bits=QUANTIZE)
            nn.quantize(layer.gating, bits=QUANTIZE)
    text_tok = sentencepiece.SentencePieceProcessor(
        str(hf_get(hf_get(raw_config["tokenizer_name"], REPO))))
    mimi = models.mimi.Mimi(models.mimi_202407(lm_config.generated_codebooks))
    mimi.load_pytorch_weights(str(hf_get(hf_get(raw_config["mimi_name"], REPO))), strict=True)

    tts = TTSModel(lm, mimi, text_tok, voice_repo=VOICE_REPO, n_q=32, temp=TEMP,
                   cfg_coef=CFG, max_padding=8, initial_padding=2, final_padding=4,
                   padding_bonus=PADDING_BONUS, raw_config=raw_config)
    # Distilled-CFG checkpoints take the coefficient as a condition instead.
    CFG_COND = None
    if tts.valid_cfg_conditionings:
        CFG_COND = tts.cfg_coef
        tts.cfg_coef = 1.0
    voice_path = tts.get_voice_path(VOICE)
    SR = int(tts.mimi.sample_rate)
    log(f"loaded {REPO} in {(time.perf_counter() - t0) * 1000:.0f}ms "
        f"voice={VOICE} q={QUANTIZE or 'bf16'} sr={SR}")
except Exception as e:
    respond(f"error:failed to load model: {e}")
    sys.exit(1)


def _render(text):
    entries = [tts.prepare_script([text], padding_between=1)]
    attrs = [tts.make_condition_attributes([voice_path], CFG_COND)]
    result = tts.generate(entries, attrs, prefixes=None,
                          cfg_is_no_prefix=False, cfg_is_no_text=False)
    if not result.frames:
        raise RuntimeError("empty audio")
    # Mimi decodes frame by frame and is stateful: reset between requests or
    # the next sentence starts with the tail of this one.
    pcm = mx.concat([tts.mimi.decode_step(f) for f in result.frames], axis=-1)
    tts.mimi.reset_all()
    end = result.end_steps[0]
    n = pcm.shape[-1] if end is None else int(SR * (end + tts.final_padding) / tts.mimi.frame_rate)
    return np.array(mx.clip(pcm[0, 0, :n], -1, 1), dtype=np.float32)


def synth(out_path, text):
    t0 = time.perf_counter()
    audio = _render(text)
    sf.write(out_path, audio, SR)
    if BENCH:
        total = (time.perf_counter() - t0) * 1000
        dur = len(audio) / float(SR)
        log(f"bench engine=kyutai chars={len(text)} synth_ms={total:.0f} "
            f"ttfa_ms={total:.0f} audio_s={dur:.2f} rtf={total / 1000.0 / max(dur, 1e-6):.3f}")


try:
    t0 = time.perf_counter()
    _render("Bonjour." if LANG == "fr" else "Hello.")
    log(f"warmup {(time.perf_counter() - t0) * 1000:.0f}ms")
except Exception as e:
    log(f"warmup failed (non-fatal): {e}")

respond("ready")
serve(synth, respond)
