#!/usr/bin/env python3
"""Measure Defoko VCV's vowel spectra (analysis only; no audio is copied).

Reads the vowel-only recordings of a Defoko VCV bank, finds the vowels with
the help of its oto.ini, and prints:
  - the mean pitch F0 and the energy shares in a few frequency bands,
  - the level of harmonics k = 1..24 (dB over the strongest) per vowel as a
    Python dict to paste into VOWEL_HARMONICS_DB in synth_voice.py.

Usage:
    python3 voice/measure_defoko.py [defoko_dir]

The default defoko_dir is ~/.local/share/OpenUtau/Singers/DefokoVCV.
"""

from __future__ import annotations

import sys
import wave
from pathlib import Path

import numpy as np

RATE = 44_100  # Defoko VCV sample rate
HARMONICS = 24
BANDS = ((0, 1000), (1000, 2000), (2000, 4000), (4000, 8000), (8000, 12000), (12000, 22000))
# Vowel-only recordings of Defoko VCV and the vowels they hold, in order.
VOWEL_FILES = {
    "_a_u_e_i_a_a.wav": "aueiaa",
    "_i_e_o_u_i_i.wav": "ieouii",
    "_e_a_i_o_e_e.wav": "eaioee",
    "_o_i_u_a_o_o.wav": "oiuaoo",
    "_u_o_a_e_u_u.wav": "uoaeuu",
}
WINDOW_START_SECS = 0.12  # after the vowel start
WINDOW_LEN_SECS = 0.20


def load_wav(path: Path) -> np.ndarray:
    with wave.open(str(path), "rb") as w:
        if (w.getnchannels(), w.getsampwidth(), w.getframerate()) != (1, 2, RATE):
            raise SystemExit(f"{path.name}: expected 44.1 kHz mono 16-bit")
        return np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(np.float64) / 32768.0


def vowel_starts(lines: list[str], fname: str) -> list[float]:
    """Vowel start times in seconds: oto offset + preutterance of the kana entries.

    Some vowels have two kana aliases (for example o and wo) a few ms apart;
    entries closer than 80 ms are one vowel, so they are merged.
    """
    entries: list[tuple[float, float]] = []
    for line in lines:
        if not line.startswith(fname + "="):
            continue
        parts = line.split("=", 1)[1].split(",")
        alias = ",".join(parts[:-5])
        if not any(ord(c) >= 0x3000 for c in alias):
            continue
        offset_ms, preutterance_ms = float(parts[-5]), float(parts[-2])
        if not entries or offset_ms - entries[-1][0] > 80.0:
            entries.append((offset_ms, offset_ms + preutterance_ms))
    return [start_ms / 1000.0 for _, start_ms in entries]


def frame_f0(seg: np.ndarray) -> float:
    """Median F0 of a steady vowel piece (autocorrelation, 40 ms frames)."""
    n = int(0.04 * RATE)
    vals: list[float] = []
    for i in range(0, len(seg) - n, int(0.005 * RATE)):
        s = seg[i : i + n] - seg[i : i + n].mean()
        s *= np.hanning(n)
        ac = np.correlate(s, s, "full")[n - 1 :]
        if ac[0] <= 0.0:
            continue
        ac /= ac[0]
        lo, hi = int(RATE / 600.0), int(RATE / 80.0)
        peak = float(np.max(ac[lo:hi]))
        if peak < 0.5:
            continue
        lag = lo + int(np.argmax(ac[lo:hi]))
        a, b, c = ac[lag - 1], ac[lag], ac[lag + 1]
        lag = lag + 0.5 * (a - c) / (a - 2.0 * b + c + 1e-12)
        vals.append(RATE / lag)
    if not vals:
        raise SystemExit("no stable pitch found in a vowel window")
    return float(np.median(vals))


def analyse_window(seg: np.ndarray) -> tuple[float, np.ndarray, np.ndarray]:
    """Return (F0, band shares, linear power of harmonics k = 1..24)."""
    f0 = frame_f0(seg)
    w = np.hanning(len(seg))
    power = np.abs(np.fft.rfft(seg * w)) ** 2
    freqs = np.fft.rfftfreq(len(seg), 1.0 / RATE)
    total = float(power.sum())
    shares = np.array([power[(freqs >= a) & (freqs < b)].sum() / total for a, b in BANDS])
    # Find each harmonic near k * F0 of this note (F0 moves a little per note).
    harmonics = np.array([
        power[(freqs > k * f0 - 15.0) & (freqs < k * f0 + 15.0)].max()
        for k in range(1, HARMONICS + 1)
    ])
    return f0, shares, harmonics


def main(argv: list[str]) -> int:
    default = Path.home() / ".local/share/OpenUtau/Singers/DefokoVCV"
    root = Path(argv[1]) if len(argv) > 1 else default
    oto = root / "oto.ini"
    if not root.is_dir() or not oto.is_file():
        raise SystemExit(f"Defoko VCV folder not found: {root}")
    lines = oto.read_bytes().decode("cp932").splitlines()

    f0s: dict[str, list[float]] = {}
    shares: dict[str, list[np.ndarray]] = {}
    powers: dict[str, list[np.ndarray]] = {}
    for fname, vowels in VOWEL_FILES.items():
        wav = load_wav(root / fname)
        starts = vowel_starts(lines, fname)
        if len(starts) != len(vowels):
            raise SystemExit(f"{fname}: found {len(starts)} vowels in oto.ini, expected {len(vowels)}")
        for start, vowel in zip(starts, vowels):
            a = int((start + WINDOW_START_SECS) * RATE)
            b = a + int(WINDOW_LEN_SECS * RATE)
            if b > len(wav):
                a, b = len(wav) - int(WINDOW_LEN_SECS * RATE), len(wav)
            f0, band, harm = analyse_window(wav[a:b])
            f0s.setdefault(vowel, []).append(f0)
            shares.setdefault(vowel, []).append(band)
            powers.setdefault(vowel, []).append(harm)

    print(f"Defoko VCV at {root}")
    print("vowel | n | mean F0 Hz | energy shares % (below 1k / 1-2k / 2-4k / 4-8k / 8-12k / 12k+)")
    table: dict[str, tuple[float, ...]] = {}
    for vowel in "aiueo":
        mean_shares = np.mean(shares[vowel], axis=0)
        mean_power = np.mean(powers[vowel], axis=0)  # average energy of the six notes
        db = 10.0 * np.log10(mean_power / mean_power.max())
        table[vowel] = tuple(round(float(v), 1) for v in db)
        print(
            f"  {vowel}   | {len(f0s[vowel])} | {np.mean(f0s[vowel]):8.1f}   | "
            + " / ".join(f"{100.0 * s:.1f}" for s in mean_shares)
        )
    print("strongest harmonic of each vowel (k):", {v: int(np.argmax(table[v])) + 1 for v in "aiueo"})
    print()
    print("VOWEL_HARMONICS_DB = {")
    for vowel in "aiueo":
        vals = table[vowel]
        print(f'    "{vowel}": (')
        for i in range(0, len(vals), 8):
            print("        " + ", ".join(f"{v:.1f}" for v in vals[i : i + 8]) + ",")
        print("    ),")
    print("}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
