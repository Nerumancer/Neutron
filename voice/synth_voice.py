#!/usr/bin/env python3
"""Synthesize a smooth, Defoko-style vowel voice from sine waves.

Step 1 of the voice-first plan: no recordings, no real singer. Each vowel is
a stack of 24 sine harmonics (additive synthesis). The harmonic levels follow
the measured vowel spectra of the free UTAU voicebank Defoko VCV, so the
character is close to hers; no Defoko audio is copied. A small scoop, gentle
vibrato and smooth envelopes make our voice smoother than the reference. No
noise is added: the tone is pure harmonics.

Usage:
    python3 voice/synth_voice.py [out_dir] [--pitch G#3|A3|C4|E4|A4|C5|E5|HZ]

Writes 48 kHz, mono, 16-bit WAV files a.wav, i.wav, u.wav, e.wav, o.wav and
vowels.wav (all five in a row). Default out_dir is voice/samples/<pitch>/.
"""

from __future__ import annotations

import argparse
import sys
import wave
from pathlib import Path

import numpy as np

RATE = 48_000
NOTE_SECS = 0.90
GAP_SECS = 0.08  # silence between vowels in vowels.wav
ATTACK_SECS = 0.04
RELEASE_SECS = 0.10
PEAK = 0.70  # hard peak cap, about -3 dBFS
TARGET_RMS = 0.20  # same loudness for every vowel, about -14.0 dBFS

PITCHES = {
    "G#3": 207.65,  # Defoko VCV is recorded near this pitch (208.5 Hz)
    "A3": 220.00,
    "C4": 261.63,
    "E4": 329.63,
    "A4": 440.00,
    "C5": 523.25,
    "E5": 659.26,
}
DEFAULT_PITCH = "G#3"  # the pitch of the reference bank

# Seeded random streams for the parts of each note (same files on every run).
TAG_PITCH = "pitch"
TAG_PHASE = "phase"
TAG_AMP = "amp"

# Natural pitch movement of a held sung note: a small scoop up into the note,
# slow drift, and light vibrato that fades in after the attack.
VIB_RATE_HZ = 5.4
VIB_CENTS = 12.0
VIB_WOBBLE = 0.10
VIB_WOBBLE_HZ = 0.7
VIB_DELAY_SECS = 0.22
VIB_RAMP_SECS = 0.28
SCOOP_CENTS = 30.0
SCOOP_TAU_SECS = 0.04
DRIFT_CENTS = 2.0
DRIFT_CUTOFF_HZ = 1.5

# Measured level of each harmonic k = 1..24 (k * F0) of Defoko VCV's five
# vowels, in dB relative to the strongest harmonic: mean energy over the six
# vowel notes per vowel (vowel files of the bank), each harmonic read at the
# note's own F0 (about 208 Hz). 24 harmonics reach about 5 kHz, the top of
# Defoko's band. Run voice/measure_defoko.py to print this table again.
# Our synth shifts this pattern with pitch, so the formants follow the note
# like a resampled Defoko vowel.
VOWEL_HARMONICS_DB: dict[str, tuple[float, ...]] = {
    "a": (
        -5.6, -7.5, -7.9, -5.6, 0.0, -4.1, -13.6, -12.2,
        -12.1, -15.7, -20.2, -25.6, -27.5, -31.1, -34.4, -29.1,
        -26.6, -26.5, -27.9, -29.3, -32.1, -37.7, -41.2, -51.4,
    ),
    "i": (
        -3.0, 0.0, -21.9, -27.8, -32.0, -34.5, -35.5, -35.4,
        -34.8, -42.8, -37.1, -34.8, -30.0, -21.3, -17.5, -21.2,
        -22.2, -22.4, -28.6, -27.8, -30.9, -30.6, -36.1, -35.6,
    ),
    "u": (
        -7.5, 0.0, -20.0, -26.1, -30.1, -30.3, -27.6, -17.3,
        -21.4, -40.8, -36.5, -39.8, -38.6, -36.7, -33.0, -29.5,
        -34.3, -35.8, -40.1, -41.1, -43.9, -41.1, -46.8, -52.1,
    ),
    "e": (
        -3.1, 0.0, -7.1, -16.7, -22.2, -24.6, -28.9, -27.7,
        -27.6, -33.2, -30.1, -18.4, -11.6, -22.7, -30.0, -27.2,
        -21.5, -20.0, -24.2, -25.6, -26.4, -34.2, -44.6, -46.1,
    ),
    "o": (
        -4.8, -0.2, -0.3, 0.0, -6.0, -9.9, -27.5, -31.3,
        -37.4, -42.3, -37.5, -36.0, -34.9, -45.0, -46.2, -48.1,
        -45.4, -28.9, -29.1, -31.0, -48.9, -51.9, -56.0, -62.2,
    ),
}

# Never let a harmonic reach Nyquist (checked for every allowed pitch).
HIGHEST_HARMONIC_HZ = 20_000.0

# Gentle life in the loudness: a soft swell and a little shimmer.
SWELL = 0.05
SHIMMER = 0.010
SHIMMER_HZ = 8.0


def parse_pitch(text: str) -> tuple[str, float]:
    """Turn 'G#3' or '440' into (label, frequency in Hz)."""
    key = text.strip().upper()
    if key in PITCHES:
        return key.lower(), PITCHES[key]
    try:
        hz = float(key)
    except ValueError:
        raise SystemExit(
            f"unknown pitch {text!r}; use one of {', '.join(PITCHES)} or a frequency in Hz"
        )
    if not 55.0 <= hz <= 1500.0:
        raise SystemExit(f"pitch {hz} Hz is outside 55-1500 Hz")
    return f"{hz:.0f}hz", hz


def note_rng(vowel: str, f0: float, tag: str) -> np.random.Generator:
    """Deterministic random stream for one aspect of one note (same files each run)."""
    seed = [int(round(f0 * 10.0)), *vowel.encode("ascii"), *tag.encode("ascii")]
    return np.random.default_rng(np.random.SeedSequence(seed))


def _rms(samples: np.ndarray) -> float:
    """Root-mean-square level of a signal (0.0 for an empty array)."""
    return float(np.sqrt(np.mean(samples**2))) if samples.size else 0.0


def smooth_noise(rng: np.random.Generator, n: int, cutoff_hz: float) -> np.ndarray:
    """Low-passed random signal with unit RMS (slow, organic motion)."""
    raw = rng.standard_normal(n)
    spec = np.fft.rfft(raw)
    freqs = np.fft.rfftfreq(n, 1.0 / RATE)
    spec /= 1.0 + (freqs / cutoff_hz) ** 2
    out = np.fft.irfft(spec, n)
    out -= out.mean()
    std = float(out.std())
    return out / std if std > 0.0 else out


def harmonic_amplitudes(f0: float, vowel: str) -> np.ndarray:
    """Linear amplitude of harmonic k * f0 from the measured vowel spectrum."""
    table = np.asarray(VOWEL_HARMONICS_DB[vowel], dtype=np.float64)
    count = min(len(table), int(HIGHEST_HARMONIC_HZ // f0))
    return 10.0 ** (table[:count] / 20.0)


def pitch_curve(n: int, f0_base: float, rng: np.random.Generator) -> np.ndarray:
    """Fundamental frequency in Hz per sample: scoop, drift and light vibrato."""
    t = np.arange(n, dtype=np.float64) / RATE
    depth = np.clip((t - VIB_DELAY_SECS) / VIB_RAMP_SECS, 0.0, 1.0)
    depth = depth * depth * (3.0 - 2.0 * depth)
    wobble = 1.0 + VIB_WOBBLE * np.sin(
        2.0 * np.pi * VIB_WOBBLE_HZ * t + rng.uniform(0.0, 2.0 * np.pi)
    )
    vib = VIB_CENTS * depth * wobble * np.sin(
        2.0 * np.pi * VIB_RATE_HZ * t + rng.uniform(0.0, 2.0 * np.pi)
    )
    scoop = -SCOOP_CENTS * np.exp(-t / SCOOP_TAU_SECS)
    drift = DRIFT_CENTS * smooth_noise(rng, n, DRIFT_CUTOFF_HZ)
    cents = vib + scoop + drift
    return f0_base * 2.0 ** (cents / 1200.0)


def amplitude_envelope(n: int, rng: np.random.Generator | None = None) -> np.ndarray:
    """Raised-cosine attack and release, a soft swell, and slow shimmer."""
    t = np.arange(n, dtype=np.float64) / RATE
    total = max(n / RATE, 1e-9)
    env = np.ones(n, dtype=np.float64)
    attack = min(int(ATTACK_SECS * RATE), n // 2)
    release = min(int(RELEASE_SECS * RATE), n // 2)
    if attack > 0:
        env[:attack] = 0.5 - 0.5 * np.cos(np.linspace(0.0, np.pi, attack))
    if release > 0:
        env[-release:] = 0.5 + 0.5 * np.cos(np.linspace(0.0, np.pi, release))
    env *= 1.0 + SWELL * np.sin(np.pi * t / total)
    if rng is not None and SHIMMER > 0.0:
        env *= 1.0 + SHIMMER * smooth_noise(rng, n, SHIMMER_HZ)
    return env


def synthesize_note(vowel: str, f0: float = PITCHES[DEFAULT_PITCH], seconds: float = NOTE_SECS) -> np.ndarray:
    """One sustained vowel note: same RMS for every vowel, peak at or below PEAK."""
    n = int(round(seconds * RATE))
    if n < 2:
        return np.zeros(max(n, 0), dtype=np.float64)
    phase = 2.0 * np.pi * np.cumsum(pitch_curve(n, f0, note_rng(vowel, f0, TAG_PITCH))) / RATE
    amps = harmonic_amplitudes(f0, vowel)

    # Spread the harmonic phases so the waveform is soft, not a sharp buzz.
    offsets = note_rng(vowel, f0, TAG_PHASE).uniform(0.0, 2.0 * np.pi, len(amps))
    tone = np.zeros(n, dtype=np.float64)
    for k, (amp, offset) in enumerate(zip(amps, offsets), start=1):
        tone += amp * np.sin(k * phase + offset)

    tone *= amplitude_envelope(n, note_rng(vowel, f0, TAG_AMP))
    level = _rms(tone)
    if level > 0.0:
        tone *= TARGET_RMS / level
    peak = float(np.max(np.abs(tone)))
    if peak > PEAK:
        tone *= PEAK / peak
    return tone


def write_wav(path: Path, samples: np.ndarray) -> None:
    pcm = np.clip(np.round(samples * 32767.0), -32768, 32767).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(pcm.tobytes())


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Synthesize the Neutron voice's Japanese vowels")
    parser.add_argument("out_dir", nargs="?", help="output folder (default voice/samples/<pitch>/)")
    parser.add_argument(
        "--pitch",
        default=DEFAULT_PITCH,
        help=f"one of {', '.join(PITCHES)} or a frequency in Hz (default {DEFAULT_PITCH})",
    )
    args = parser.parse_args(argv[1:])

    label, f0 = parse_pitch(args.pitch)
    root = Path(__file__).resolve().parent
    out = Path(args.out_dir) if args.out_dir else root / "samples" / label
    out.mkdir(parents=True, exist_ok=True)

    notes: list[np.ndarray] = []
    for vowel in VOWEL_HARMONICS_DB:
        note = synthesize_note(vowel, f0)
        notes.append(note)
        path = out / f"{vowel}.wav"
        write_wav(path, note)
        print(f"wrote {path} ({len(note) / RATE:.2f} s, {RATE} Hz mono, {f0:.2f} Hz)")

    gap = np.zeros(int(GAP_SECS * RATE), dtype=np.float64)
    parts: list[np.ndarray] = []
    for i, note in enumerate(notes):
        if i:
            parts.append(gap)
        parts.append(note)
    joined = np.concatenate(parts)
    path = out / "vowels.wav"
    write_wav(path, joined)
    print(f"wrote {path} ({len(joined) / RATE:.2f} s, {RATE} Hz mono)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
