"""
OpenDJDecks Remote Stems Separation Service (Modal GPU).

Deploys two endpoints under the Modal app "opendjdecks-stems":
  - GET  health:   Lightweight CPU endpoint for connectivity & auth checks.
  - POST separate: NVIDIA T4 GPU endpoint running htdemucs to separate
                   an input audio track into 3 stems (vocals, drums, bass)
                   returned as length-prefixed 16-bit 44.1 kHz stereo FLACs.

Binary response format ("ODST3FLC"):
  - 8 bytes:  magic b"ODST3FLC"
  - 4 bytes:  u32 little-endian sample_rate (44100)
  - Repeat 3 times in exact order [vocals, drums, bass]:
      - 4 bytes: u32 little-endian byte length N
      - N bytes: raw 16-bit stereo 44.1 kHz FLAC data

Setup:
  modal secret create --force opendjdecks-stems-secret STEMS_API_TOKEN=<random-hex>
  modal deploy tools/modal_stems.py
"""

from __future__ import annotations

import hmac
import io
import os
import re
import struct
import subprocess
import tempfile
from pathlib import Path

import modal

APP_NAME = "opendjdecks-stems"
SECRET_NAME = "opendjdecks-stems-secret"
MODEL_NAME = "htdemucs"
TARGET_SAMPLE_RATE = 44100
STEM_ORDER = ("vocals", "drums", "bass")
RESPONSE_MAGIC = b"ODST3FLC"

app = modal.App(APP_NAME)
stems_secret = modal.Secret.from_name(SECRET_NAME)


def _download_htdemucs() -> None:
    """Pre-download htdemucs weights into the container image for fast cold starts."""
    from demucs.pretrained import get_model

    get_model(MODEL_NAME)


health_image = modal.Image.debian_slim(python_version="3.11").pip_install(
    "fastapi[standard]"
)

gpu_image = (
    modal.Image.debian_slim(python_version="3.11")
    .apt_install("ffmpeg", "libsndfile1")
    .pip_install(
        "numpy<2",
        "torch==2.5.1",
        "torchaudio==2.5.1",
        "demucs==4.0.1",
        "soundfile",
        "fastapi[standard]",
    )
    .run_function(_download_htdemucs)
)

with health_image.imports():
    from fastapi import Request
    from fastapi.responses import JSONResponse

with gpu_image.imports():
    from fastapi import Request
    from fastapi.responses import JSONResponse, Response


def _verify_bearer_token(auth_header: str | None) -> bool:
    """Constant-time verification of Authorization: Bearer <STEMS_API_TOKEN>."""
    expected = os.environ.get("STEMS_API_TOKEN", "")
    if not expected or not auth_header:
        return False
    prefix = "Bearer "
    if not auth_header.startswith(prefix):
        return False
    provided = auth_header[len(prefix) :].strip()
    if not provided:
        return False
    return hmac.compare_digest(provided, expected)


def _safe_extension(filename_header: str | None) -> str:
    """Extract a safe lowercase audio file extension from X-Filename, defaulting to .mp3."""
    if not filename_header:
        return ".mp3"
    suffix = Path(filename_header.strip()).suffix.lower()
    if re.fullmatch(r"\.[a-z0-9]{1,8}", suffix):
        return suffix
    return ".mp3"


@app.function(
    image=health_image,
    secrets=[stems_secret],
    scaledown_window=60,
    timeout=30,
)
@modal.fastapi_endpoint(method="GET")
async def health(request: Request):
    """Lightweight CPU health check (never spins up a GPU container)."""
    if not _verify_bearer_token(request.headers.get("authorization")):
        return JSONResponse({"ok": False, "error": "unauthorized"}, status_code=401)

    return JSONResponse({"ok": True, "model": MODEL_NAME, "gpu": "T4"})


@app.cls(
    gpu="T4",
    image=gpu_image,
    secrets=[stems_secret],
    scaledown_window=45,
    timeout=300,
)
class StemSeparator:
    @modal.enter()
    def load_model(self) -> None:
        from demucs.pretrained import get_model

        self.model = get_model(MODEL_NAME)
        self.model.to("cuda")
        self.model.eval()
        self.source_indices = {
            name: self.model.sources.index(name) for name in STEM_ORDER
        }

    @modal.fastapi_endpoint(method="POST")
    async def separate(self, request: Request):
        import numpy as np
        import soundfile as sf
        import torch
        from demucs.apply import apply_model

        if not _verify_bearer_token(request.headers.get("authorization")):
            return JSONResponse({"ok": False, "error": "unauthorized"}, status_code=401)

        body = await request.body()
        if not body:
            return JSONResponse({"ok": False, "error": "empty body"}, status_code=400)

        ext = _safe_extension(request.headers.get("x-filename"))

        with tempfile.NamedTemporaryFile(suffix=ext, delete=True) as tmp_in:
            tmp_in.write(body)
            tmp_in.flush()

            proc = subprocess.run(
                [
                    "ffmpeg",
                    "-nostdin",
                    "-v",
                    "error",
                    "-i",
                    tmp_in.name,
                    "-f",
                    "f32le",
                    "-acodec",
                    "pcm_f32le",
                    "-ac",
                    "2",
                    "-ar",
                    str(TARGET_SAMPLE_RATE),
                    "pipe:1",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )

        if proc.returncode != 0 or not proc.stdout:
            err = proc.stderr.decode("utf-8", errors="replace").strip()[:300]
            return JSONResponse(
                {"ok": False, "error": f"ffmpeg decode failed: {err}"},
                status_code=400,
            )

        pcm = np.frombuffer(proc.stdout, dtype=np.float32)
        num_frames = pcm.size // 2
        if num_frames == 0:
            return JSONResponse(
                {"ok": False, "error": "decoded audio is empty"}, status_code=400
            )
        # Shape: (channels=2, frames)
        stereo = pcm[: num_frames * 2].reshape(num_frames, 2).T.copy()

        wav = torch.from_numpy(stereo)
        ref = wav.mean(0)
        ref_mean = ref.mean()
        ref_std = ref.std()
        if ref_std > 1e-8:
            wav_norm = (wav - ref_mean) / ref_std
        else:
            wav_norm = wav

        with torch.inference_mode():
            sources = apply_model(
                self.model,
                wav_norm.unsqueeze(0),
                device="cuda",
                shifts=1,
                split=True,
                overlap=0.25,
                progress=False,
            )[0]

        if ref_std > 1e-8:
            sources = sources * ref_std + ref_mean

        sources_cpu = sources.cpu().numpy()

        out = bytearray()
        out.extend(RESPONSE_MAGIC)
        out.extend(struct.pack("<I", TARGET_SAMPLE_RATE))

        for stem_name in STEM_ORDER:
            idx = self.source_indices[stem_name]
            # soundfile expects shape (frames, channels)
            stem_audio = np.clip(sources_cpu[idx].T, -1.0, 1.0)
            buf = io.BytesIO()
            sf.write(
                buf,
                stem_audio,
                TARGET_SAMPLE_RATE,
                format="FLAC",
                subtype="PCM_16",
            )
            flac_bytes = buf.getvalue()
            out.extend(struct.pack("<I", len(flac_bytes)))
            out.extend(flac_bytes)

        return Response(content=bytes(out), media_type="application/octet-stream")

