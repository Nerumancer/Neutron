#!/usr/bin/env python3
"""Build the NF-01 unit bank with eSpeak NG: wavs, oto.ini, units.csv and
character.yaml.

Usage:
    python3 voice/build_espeak_bank.py [out_dir] [--espeak /path/to/espeak-ng]

NF-01 is a clean synthetic female voice made with eSpeak NG and the voice
recipe `voice/espeak/nf01` (variant `ja+nf01`).  It is built in five pitch
layers (G#3, C4, E4, G#4, C5, four semitones apart): eSpeak's voice `pitch`
setting changes only f0 and keeps the vowel formants, so every layer is the
same voice at another pitch, and the singer never shifts a unit by more than
about two semitones over the range of the layers.  eSpeak's spoken mora is
only the start: its vowel fades out after about one second, so the vowel is
cut at its strongest point and continued with a pitch-synchronous
overlap-add loop of its own waveform (steady vowel body 1.35 s; 1.20 s for
ん).  Every unit is then resampled to 48 kHz and normalised to the sine
bank's level (vowel RMS 0.20, peak at or below 0.70).  りゃ, りゅ and りょ
are sent as eSpeak phoneme input (`[[r`_j'a]]` etc.) because plain kana makes
eSpeak say them with an extra vowel.

The builder copies the system espeak-ng-data folder into a temporary folder,
adds `voice/espeak/nf01` as `voices/!v/nf01`, and renders every mora in
every layer there; the system data is not changed.  It needs `espeak-ng`
(tested with 1.52.0) and NumPy, nothing else.

Output (default `voice/bank/NF-01/`):
- one wav per mora and pitch layer (48 kHz mono 16-bit, 535 files): the base
  G#3 layer is `<romaji>.wav`; the C4, E4, G#4 and C5 layers add `_c4`,
  `_e4`, `_g#4` and `_c5` to the name;
- `oto.ini` (UTF-8; alias, offset, consonant, cutoff, preutterance, overlap);
- `units.csv` (file, alias, measured F0, MIDI key, source; 545 rows);
- `character.yaml`.

The build checks every unit and writes nothing if a check fails: no clipped
eSpeak render, steady sustained part (RMS wobble under 4 %), measured pitch
within 2.5 % of the layer pitch, no clipped samples after normalisation, peak
at or below 0.70.
"""

from __future__ import annotations

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
import wave
from dataclasses import dataclass
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bank_files as bf
import synth_mora as sm

RATE_IN = 22_050  # eSpeak NG WAV output rate
RATE_OUT = 48_000  # bank rate, same as the sine bank
VOWEL_RMS = 0.20  # loudness target for the vowel body of every unit
PEAK_CAP = 0.70  # hard peak limit
SUSTAIN_SECS = 1.35  # steady vowel body for held notes
N_SECS = 1.20  # moraic nasal ん: steady nasal hum
RELEASE_SECS = 0.09  # cosine fade-out at the end of every unit
FADE_IN_SECS = 0.002
SRC_TAG = "espeak-nf01"
MAX_SUSTAIN_CV = 0.04  # steady sustained part: RMS spread over mean
ONSET_MIN_MS = 20  # below this a consonant mora uses the peak-ratio onset
ONSET_PEAK_RATIO = 0.60  # fallback vowel onset as a share of the rise to the peak

# Pitch layers: (file-name suffix, layer name, eSpeak `pitch` value, nominal Hz).
# eSpeak's voice pitch value is about f0 + 9 Hz; these values land on the
# named notes.  Four semitones between layers keep every note from F#3 to D5
# within two semitones of a layer.
PITCH_LAYERS = (
    ("", "G#3", 218, 207.65),  # the recipe's own pitch
    ("_c4", "C4", 271, 261.63),
    ("_e4", "E4", 339, 329.63),
    ("_g#4", "G#4", 424, 415.30),
    ("_c5", "C5", 532, 523.25),
)
PITCH_BAND = (0.80, 1.25)  # f0 search band around a layer's nominal pitch
PITCH_TOLERANCE = 0.025  # measured f0 may differ from nominal by this share
_PITCH_LINE = re.compile(r"(?m)^pitch\s+\d+\s+\d+\s*$")

# eSpeak NG speaks りゃ, りゅ and りょ with a second vowel attached
# (r`_j'aa, r`_j'au, r`_j'ao), which sounds like an extra mora.  Phoneme input
# gives the single mora (as in kya/kyu/kyo, with r).
PHONEME_INPUT = {"rya": "[[r`_j'a]]", "ryu": "[[r`_j'u]]", "ryo": "[[r`_j'o]]"}

CHARACTER_YAML = (
    "name: NF-01\n"
    "author: Neutron project\n"
    "voice: adult synthetic voice (eSpeak NG, NF-01 tune)\n"
    "web: https://github.com/Nerumancer/Neutron-Voicebanks\n"
    "version: 0.1.0\n"
)


def _load_wav(path: Path) -> tuple[np.ndarray, int]:
    with wave.open(str(path), "rb") as w:
        if (w.getnchannels(), w.getsampwidth()) != (1, 2):
            raise ValueError(f"{path.name}: expected mono 16-bit WAV")
        sr = w.getframerate()
        x = np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(np.float64) / 32768.0
    return x, sr


def _frame_rms(x: np.ndarray, win: int, hop: int) -> np.ndarray:
    return np.array(
        [float(np.sqrt(np.mean(x[i : i + win] ** 2))) for i in range(0, len(x) - win + 1, hop)]
    )


def _analyse_mora(x: np.ndarray) -> dict[str, float]:
    """Find the active part, vowel onset and vowel peak of one eSpeak mora.

    The active part starts where the 30 ms RMS rises above 2 % of its maximum.
    The vowel peak is the loudest periodic frame (autocorrelation > 0.55).
    The vowel onset is the first frame whose spectrum (80-4500 Hz) is within
    6 dB RMS of the peak spectrum for three frames in a row.
    """
    sr = RATE_IN
    n, h = int(0.03 * sr), int(0.005 * sr)
    rms = _frame_rms(x, n, h)
    if rms.size == 0 or rms.max() <= 0.0:
        raise ValueError("empty render")
    mx = float(rms.max())
    active = np.where(rms > 0.02 * mx)[0]
    if active.size == 0:
        raise ValueError("no active audio")
    first, last = int(active[0]), int(active[-1])
    a = first * h
    b = min(len(x), last * h + n)
    if (b - a) < int(0.08 * sr):
        raise ValueError("active part shorter than 80 ms")
    w = np.hanning(n)
    spec = np.array(
        [np.abs(np.fft.rfft(x[i * h : i * h + n] * w)) ** 2 for i in range(rms.size)]
    ) + 1e-12
    freqs = np.fft.rfftfreq(n, 1.0 / sr)
    db = 10.0 * np.log10(spec[:, (freqs >= 80.0) & (freqs <= 4500.0)])
    lo, hi = sr // 400, sr // 120
    periodic = np.zeros(rms.size)
    for i in range(first, last + 1):
        fr = x[i * h : i * h + n] - x[i * h : i * h + n].mean()
        ac = np.correlate(fr, fr, "full")[n - 1 :]
        if ac[0] > 0.0:
            periodic[i] = float(ac[lo:hi].max() / ac[0])
    voiced = np.arange(first, last + 1)[periodic[first : last + 1] > 0.55]
    if voiced.size == 0:
        raise ValueError("no voiced frames")
    pk = int(voiced[np.argmax(rms[voiced])])
    ref = db[max(0, pk - 4) : pk + 5].mean(axis=0)
    ref = ref - ref.max()
    dist = np.sqrt(
        np.mean(
            (np.maximum(db - db.max(axis=1, keepdims=True), -45.0) - np.maximum(ref, -45.0)) ** 2,
            axis=1,
        )
    )
    onset = first
    for i in range(first, max(first + 1, pk - 8)):
        if np.all(dist[i : i + 3] < 6.0) and np.all(rms[i : i + 3] > 0.06 * mx):
            onset = i
            break
    return {"start": a / sr, "onset": onset * h / sr, "peak": (pk * h + n // 2) / sr}


def _measure_f0(x: np.ndarray, sr: int, lo: float, hi: float) -> float:
    """F0 from harmonic peaks (comb search `lo`-`hi` Hz) of a steady vowel piece."""
    n = min(len(x), int(0.30 * sr))
    if n < int(0.05 * sr):
        raise ValueError("segment too short for pitch")
    spec = np.abs(np.fft.rfft(x[:n] * np.hanning(n), 8 * n))
    freqs = np.fft.rfftfreq(8 * n, 1.0 / sr)
    best_f, best_sum = 0.0, -1.0
    for f0 in np.arange(lo, hi, 0.02):
        total = float(np.interp(np.arange(1, 16) * f0, freqs, spec).sum())
        if total > best_sum:
            best_sum, best_f = total, float(f0)
    return best_f


def _build_unit(
    x: np.ndarray, info: dict[str, float], sustain_secs: float, f0_lo: float, f0_hi: float
) -> tuple[np.ndarray, float]:
    """Turn one eSpeak mora into a sustained unit (22.05 kHz, before normalising).

    The original render is kept from the active start to the vowel peak.  From
    the peak on, a pitch-synchronous overlap-add loop (Hann grains of two
    periods every period, read in period steps from 8 periods of the vowel
    around the peak) continues the vowel steadily for `sustain_secs`, phase
    aligned to the original at the splice.  A 90 ms cosine fade ends the unit.
    """
    sr = RATE_IN
    a = int(round(info["start"] * sr))
    splice = min(len(x) - 1, int(round(info["peak"] * sr)))
    core = x[max(0, splice - int(0.12 * sr)) : min(len(x), splice + int(0.12 * sr))]
    f0 = _measure_f0(core, sr, f0_lo, f0_hi)
    period = sr / f0
    n_pre = max(0, splice - a)

    periods = 8  # source loop length in periods
    grain_len = int(round(2.0 * period))
    hop = int(round(period))
    c0 = int(round(splice - (periods // 2) * period))
    c0 = max(0, min(c0, len(x) - int(round((periods + 2) * period)) - 2))

    # Align the loop's phase with the original at the splice.
    off = x[splice : min(len(x), splice + grain_len)]
    if len(off) < grain_len:
        off = np.pad(off, (0, grain_len - len(off)))
    r = off - off.mean()
    r /= np.std(r) + 1e-9
    best_corr, delta = -2.0, 0
    for d in range(hop):
        if c0 + d + grain_len > len(x):
            break
        s = x[c0 + d : c0 + d + grain_len]
        s = (s - s.mean()) / (np.std(s) + 1e-9)
        corr = float(np.dot(r, s) / grain_len)
        if corr > best_corr:
            best_corr, delta = corr, d

    n_sus = int(sustain_secs * sr)
    steady = np.zeros(n_sus + grain_len)
    win = 0.5 - 0.5 * np.cos(2.0 * np.pi * np.arange(grain_len) / grain_len)
    k, pos = -1, -hop
    while pos < n_sus:
        src = c0 + delta + int(round((k % periods) * period))
        grain = x[src : src + grain_len]
        if len(grain) < grain_len:
            grain = np.pad(grain, (0, grain_len - len(grain)))
        s0 = 0
        e = grain_len
        if pos < 0:
            s0 = -pos
        if pos + grain_len > len(steady):
            e = len(steady) - pos
        steady[pos + s0 : pos + e] += grain[s0:e] * win[s0:e]
        k += 1
        pos = -hop + int(round(k * period))
    steady = steady[:n_sus]

    fade = np.linspace(0.0, 1.0, grain_len, endpoint=False)
    after = x[splice : min(len(x), splice + grain_len)]
    if len(after) < grain_len:
        after = np.pad(after, (0, grain_len - len(after)))
    cross = after * (1.0 - fade) + steady[:grain_len] * fade
    out = np.concatenate([x[a:splice], cross, steady[grain_len:]])

    fi = int(FADE_IN_SECS * sr)
    out[:fi] *= np.linspace(0.0, 1.0, fi, endpoint=False)
    n_rel = int(RELEASE_SECS * sr)
    out[-n_rel:] *= 0.5 + 0.5 * np.cos(np.linspace(0.0, np.pi, n_rel))
    return out, n_pre / sr


def _resample_48k(x: np.ndarray) -> np.ndarray:
    """Band-limited 22.05 -> 48 kHz resample by exact rational FFT zero-padding (320/147)."""
    num, den = 320, 147
    if RATE_OUT * den != RATE_IN * num:
        raise ValueError("resampler rates do not match")
    n = len(x)
    n_pad = ((n + den - 1) // den) * den
    padded = np.zeros(n_pad)
    padded[:n] = x
    spec = np.fft.rfft(padded)
    m = n_pad // den * num
    out_spec = np.zeros(m // 2 + 1, dtype=complex)
    out_spec[: spec.size] = spec
    return np.fft.irfft(out_spec, m) * (m / n_pad)


@dataclass(frozen=True)
class _Stats:
    rms: float
    peak: float
    cv: float


def _finish_unit(mora: sm.Mora, x: np.ndarray, nominal: float) -> tuple[bf.Unit, _Stats]:
    """Analyse, sustain, resample, normalise and check one eSpeak mora."""
    f0_lo, f0_hi = nominal * PITCH_BAND[0], nominal * PITCH_BAND[1]
    info = _analyse_mora(x)
    sustain = N_SECS if mora.romaji == "n" else SUSTAIN_SECS
    raw, n_pre_s = _build_unit(x, info, sustain, f0_lo, f0_hi)
    y = _resample_48k(raw)
    n_pre = int(round(n_pre_s * RATE_OUT))
    sus_a = n_pre + int(0.15 * RATE_OUT)
    sus_b = len(y) - int(0.10 * RATE_OUT)
    if sus_b <= sus_a:
        raise ValueError("unit too short")
    sus = y[sus_a:sus_b]
    rms = float(np.sqrt(np.mean(sus**2)))
    peak = float(np.abs(y).max())
    if rms <= 0.0 or peak <= 0.0:
        raise ValueError("silent unit")
    y *= min(VOWEL_RMS / rms, PEAK_CAP / peak)

    peak = float(np.abs(y).max())
    sus_rms = float(np.sqrt(np.mean(y[sus_a:sus_b] ** 2)))
    frames = _frame_rms(y[sus_a:sus_b], int(0.03 * RATE_OUT), int(0.01 * RATE_OUT))
    cv = float(frames.std() / (frames.mean() + 1e-12)) if frames.size else 1.0
    f0 = _measure_f0(
        y[n_pre + int(0.10 * RATE_OUT) : n_pre + int(0.45 * RATE_OUT)], RATE_OUT, f0_lo, f0_hi
    )
    if peak > PEAK_CAP + 1e-6:
        raise ValueError(f"peak {peak:.3f} over {PEAK_CAP}")
    if cv > MAX_SUSTAIN_CV:
        raise ValueError(
            f"sustained RMS wobble {cv * 100:.1f} % over {MAX_SUSTAIN_CV * 100:.0f} %"
        )
    if abs(f0 - nominal) > PITCH_TOLERANCE * nominal:
        raise ValueError(f"pitch {f0:.1f} Hz too far from layer pitch {nominal:.1f} Hz")

    onset_ms = int(round(info["onset"] * 1000.0))
    if mora.onset and mora.onset != "N" and onset_ms < ONSET_MIN_MS:
        # The murmur is too vowel-like for the spectral onset (m, r, w):
        # estimate the vowel onset from the rise to the vowel peak instead.
        onset_ms = int(round(ONSET_PEAK_RATIO * (info["peak"] - info["start"]) * 1000.0))
    return bf.Unit(samples=y, f0=f0, onset_ms=onset_ms), _Stats(rms=sus_rms, peak=peak, cv=cv)


def _recipe_for_layer(recipe: str, pitch: int) -> str:
    """The NF-01 recipe with its `pitch` line set to one layer value."""
    new, n = _PITCH_LINE.subn(f"pitch {pitch} {pitch}", recipe)
    if n != 1:
        raise SystemExit("voice recipe must have exactly one 'pitch <base> <range>' line")
    return new


def _espeak_data_dir(espeak: str) -> Path:
    """The espeak-ng-data folder that belongs to this binary."""
    try:
        r = subprocess.run([espeak, "--version"], capture_output=True, text=True, timeout=10)
        m = re.search(r"Data at:\s*(\S+)", r.stdout + r.stderr)
        candidates = [Path(m.group(1))] if m else []
    except Exception:
        candidates = []
    candidates += [
        Path(p)
        for p in (
            "/usr/share/espeak-ng-data",
            "/usr/lib/x86_64-linux-gnu/espeak-ng-data",
            "/usr/lib/espeak-ng-data",
            "/usr/local/share/espeak-ng-data",
            "/opt/homebrew/share/espeak-ng-data",
        )
    ]
    for c in candidates:
        if (c / "voices").is_dir():
            return c
    raise SystemExit(f"cannot find espeak-ng-data for {espeak}; pass --espeak /path/to/espeak-ng")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Build the NF-01 unit bank from eSpeak NG")
    parser.add_argument("out_dir", nargs="?", help="output folder (default voice/bank/NF-01)")
    parser.add_argument("--espeak", help="path to the espeak-ng binary (default: found on PATH)")
    args = parser.parse_args(argv[1:])

    root = Path(__file__).resolve().parent
    out = Path(args.out_dir) if args.out_dir else root / "bank" / "NF-01"
    recipe = root / "espeak" / "nf01"
    if not recipe.is_file():
        raise SystemExit(f"voice recipe missing: {recipe}")
    espeak = args.espeak or shutil.which("espeak-ng")
    if not espeak:
        raise SystemExit("espeak-ng not found on PATH; install eSpeak NG or pass --espeak /path/to/espeak-ng")
    data_dir = _espeak_data_dir(espeak)

    recipe_text = recipe.read_text(encoding="utf-8")
    failures: list[str] = []
    layers: list[tuple[str, dict[str, bf.Unit]]] = []
    stats: dict[tuple[str, str], _Stats] = {}
    with tempfile.TemporaryDirectory(prefix="nf01-bank-") as tmp:
        tmp_path = Path(tmp)
        data = tmp_path / "espeak-ng-data"
        shutil.copytree(data_dir, data)
        variant_dir = data / "voices" / "!v"
        variant_dir.mkdir(parents=True, exist_ok=True)
        variant = variant_dir / "nf01"
        for suffix, layer_name, pitch, nominal in PITCH_LAYERS:
            variant.write_text(_recipe_for_layer(recipe_text, pitch), encoding="utf-8")
            renders: dict[str, np.ndarray] = {}
            for mora in sm.MORAS:
                wav_path = tmp_path / f"{mora.romaji}.wav"
                text = PHONEME_INPUT.get(mora.romaji, mora.kana)
                proc = subprocess.run(
                    [
                        espeak,
                        f"--path={tmp_path}",
                        "-v",
                        "ja+nf01",
                        "-s",
                        "100",
                        "-w",
                        str(wav_path),
                        text,
                    ],
                    capture_output=True,
                    text=True,
                )
                if proc.returncode != 0 or not wav_path.is_file():
                    raise SystemExit(
                        f"espeak-ng failed for {layer_name} {text}: {proc.stderr.strip()}"
                    )
                try:
                    x, sr = _load_wav(wav_path)
                except (ValueError, wave.Error, EOFError) as exc:
                    raise SystemExit(
                        f"espeak-ng render for {layer_name} {text} is not a usable WAV: {exc}"
                    )
                if sr != RATE_IN:
                    raise SystemExit(f"unexpected eSpeak output rate {sr} Hz (expected {RATE_IN})")
                if float(np.abs(x).max()) >= 0.999:
                    failures.append(f"{layer_name}/{mora.romaji}: eSpeak render clips")
                renders[mora.romaji] = x
            units: dict[str, bf.Unit] = {}
            for mora in sm.MORAS:
                try:
                    unit, unit_stats = _finish_unit(mora, renders[mora.romaji], nominal)
                except ValueError as exc:
                    failures.append(f"{layer_name}/{mora.romaji}: {exc}")
                    continue
                units[mora.romaji] = unit
                stats[(layer_name, mora.romaji)] = unit_stats
            layers.append((suffix, units))

    if failures:
        print("NF-01 build failed; no files written:", file=sys.stderr)
        for line in failures:
            print("  " + line, file=sys.stderr)
        return 1

    aliases, seconds = bf.write_bank(
        out, layers, src=SRC_TAG, character_yaml=CHARACTER_YAML, rate=RATE_OUT
    )

    all_units = [unit for _, units in layers for unit in units.values()]
    f0s = sorted(unit.f0 for unit in all_units)
    med = f0s[len(f0s) // 2]
    max_peak = max(s.peak for s in stats.values())
    max_cv = max(s.cv for s in stats.values())
    min_rms = min(s.rms for s in stats.values())
    layer_text = ", ".join(
        f"{name} {sorted(units[m.romaji].f0 for m in sm.MORAS)[len(sm.MORAS) // 2]:.2f} Hz"
        for (_, name, _, _), (_, units) in zip(PITCH_LAYERS, layers)
    )
    print(f"eSpeak NG: {espeak}  data: {data_dir}")
    print(
        f"wrote {len(sm.MORAS)} moras x {len(PITCH_LAYERS)} pitch layers "
        f"({aliases} aliases, {seconds:.1f} s of audio) to {out}"
    )
    print(f"layers: {layer_text}")
    print(
        f"pitch {f0s[0]:.2f}-{f0s[-1]:.2f} Hz (median {med:.2f}) | vowel RMS min {min_rms:.3f} | "
        f"peak max {max_peak:.3f} | sustain wobble max {max_cv * 100:.1f} %"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
