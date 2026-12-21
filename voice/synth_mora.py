#!/usr/bin/env python3
"""Synthesize Japanese mora (consonant + vowel) for the Neutron unit bank.

One mora is one short sung unit: a consonant made from shaped noise, a soft
voiced pre-sound or a glide into the vowel, joined by a 40 ms crossfade to the
same sine-harmonic vowel as `synth_voice.py`. No recordings are used: the
consonants are filtered noise and low-passed harmonics, with band centers and
lengths chosen from numbers measured on Defoko VCV's consonant rows (bands,
durations and levels relative to the vowel; no Defoko audio is copied).

Every mora is rendered at one pitch. Vowels use the measured Defoko vowel
table (`VOWEL_HARMONICS_DB` in `synth_voice.py`); consonant noise stays under
about 9 kHz, in the same dark range as the reference bank.
"""

from __future__ import annotations

import sys
from dataclasses import dataclass
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import synth_voice as sv

RATE = sv.RATE
VOWEL_SECS = 1.35  # long vowel body so held notes stay in the vowel
XFADE_SECS = sv.ATTACK_SECS  # consonant fades out during the vowel's attack
N_SECS = 1.20  # moraic nasal ん: long enough to hold without stretching

# Extra kana spellings that share a mora's sound, for OpenUtau / UTAU lyrics.
EXTRA_ALIASES: dict[str, tuple[str, ...]] = {"ji": ("ぢ",), "zu": ("づ",)}


@dataclass(frozen=True)
class Mora:
    romaji: str
    kana: str
    onset: str  # "" vowel only, "N" moraic nasal ん, else the consonant class
    vowel: str | None  # a i u e o, or None for ん


def _split(romaji: str) -> tuple[str, str | None]:
    if romaji == "n":  # moraic nasal ん (the n row has onset "n", vowel a/i/u/e/o)
        return "N", None
    if romaji == "wo":  # を is sung like お
        return "", "o"
    return romaji[:-1], romaji[-1]


# Gojuon (46), voiced (18), semi-voiced (5), v row (5), contracted (33): 107 moras.
_VOWELS = [("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お")]
_ROWS: list[list[tuple[str, str]]] = [
    [("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ")],
    [("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご")],
    [("sa", "さ"), ("shi", "し"), ("su", "す"), ("se", "せ"), ("so", "そ")],
    [("za", "ざ"), ("ji", "じ"), ("zu", "ず"), ("ze", "ぜ"), ("zo", "ぞ")],
    [("ta", "た"), ("chi", "ち"), ("tsu", "つ"), ("te", "て"), ("to", "と")],
    [("da", "だ"), ("de", "で"), ("do", "ど")],
    [("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の")],
    [("ha", "は"), ("hi", "ひ"), ("fu", "ふ"), ("he", "へ"), ("ho", "ほ")],
    [("ba", "ば"), ("bi", "び"), ("bu", "ぶ"), ("be", "べ"), ("bo", "ぼ")],
    [("pa", "ぱ"), ("pi", "ぴ"), ("pu", "ぷ"), ("pe", "ぺ"), ("po", "ぽ")],
    # v row: the /v/ sound of foreign words (Russian В, English v, ...).
    [("va", "ヴァ"), ("vi", "ヴィ"), ("vu", "ヴ"), ("ve", "ヴェ"), ("vo", "ヴォ")],
    [("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も")],
    [("ya", "や"), ("yu", "ゆ"), ("yo", "よ")],
    [("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ")],
    [("wa", "わ")],
]
_CONTRACTED: list[list[tuple[str, str]]] = [
    [("kya", "きゃ"), ("kyu", "きゅ"), ("kyo", "きょ")],
    [("gya", "ぎゃ"), ("gyu", "ぎゅ"), ("gyo", "ぎょ")],
    [("sha", "しゃ"), ("shu", "しゅ"), ("sho", "しょ")],
    [("ja", "じゃ"), ("ju", "じゅ"), ("jo", "じょ")],
    [("cha", "ちゃ"), ("chu", "ちゅ"), ("cho", "ちょ")],
    [("nya", "にゃ"), ("nyu", "にゅ"), ("nyo", "にょ")],
    [("hya", "ひゃ"), ("hyu", "ひゅ"), ("hyo", "ひょ")],
    [("bya", "びゃ"), ("byu", "びゅ"), ("byo", "びょ")],
    [("pya", "ぴゃ"), ("pyu", "ぴゅ"), ("pyo", "ぴょ")],
    [("mya", "みゃ"), ("myu", "みゅ"), ("myo", "みょ")],
    [("rya", "りゃ"), ("ryu", "りゅ"), ("ryo", "りょ")],
]


def _build_moras() -> tuple[Mora, ...]:
    pairs: list[tuple[str, str]] = list(_VOWELS)
    for row in _ROWS:
        pairs.extend(row)
    pairs.append(("wo", "を"))
    for row in _CONTRACTED:
        pairs.extend(row)
    pairs.append(("n", "ん"))
    out = []
    for romaji, kana in pairs:
        onset, vowel = _split(romaji)
        out.append(Mora(romaji, kana, onset, vowel))
    return tuple(out)


MORAS: tuple[Mora, ...] = _build_moras()
MORA_BY_ROMAJI: dict[str, Mora] = {m.romaji: m for m in MORAS}

# Vowel onset time in seconds for each consonant class: where the vowel starts
# (written to the `consonant` column of oto.ini). Includes any closure, burst
# and aspiration of a stop, or the short voiced tap of r.
ONSET_SECS: dict[str, float] = {
    "k": 0.075, "ky": 0.080,
    "g": 0.045, "gy": 0.050,
    "s": 0.095, "sh": 0.105,
    "z": 0.085, "j": 0.090,
    "t": 0.065, "ch": 0.085, "ts": 0.085, "d": 0.042,
    "n": 0.070, "ny": 0.080,
    "h": 0.080, "hy": 0.090, "f": 0.080,
    "v": 0.070,
    "b": 0.045, "by": 0.050,
    "p": 0.070, "py": 0.075,
    "m": 0.070, "my": 0.082,
    "y": 0.070,
    "r": 0.045, "ry": 0.060,
    "w": 0.060,
}

# Where the noise parts of a consonant sit before the vowel onset (seconds):
# closure before a burst or sibilant release, and the lead of a voiced stop's
# burst. These must fit inside ONSET_SECS, checked below.
CLOSURE_SECS: dict[str, float] = {
    "k": 0.030, "ky": 0.035, "t": 0.028, "p": 0.035, "py": 0.040,
    "ch": 0.025, "ts": 0.025, "z": 0.022, "j": 0.022,
}
VOICE_RELEASE_SECS = 0.012  # voiced stop burst starts this long before the vowel
for _onset, _closure in CLOSURE_SECS.items():
    assert _closure + 0.004 < ONSET_SECS[_onset], _onset
assert VOICE_RELEASE_SECS < min(ONSET_SECS[o] for o in ("g", "gy", "d", "b", "by"))

# Consonant classes built as one voiced glide that morphs into the vowel.
GLIDES = ("y", "w", "ry")
# Consonant classes with a palatal colour; the others take the colour of the
# vowel that follows (front vowels pull the noise band up, as in Defoko).
PALATAL = {"ky", "gy", "sh", "j", "ch", "ny", "hy", "by", "py", "my", "ry"}
# Palatal consonants that take a short [j] glide before the vowel: all of
# PALATAL except ry, which is already a glide. shi, chi and ji have vowel i
# and need no glide.
PALATAL_J = PALATAL - set(GLIDES)
# Voiced palatal consonants: their voice bar or murmur runs up to the vowel
# onset, so their [j] glide starts 10 ms early to stay clear of it.
VOICED_PALATAL = {"gy", "by", "j", "ny", "my"}
# One voiced glide whose spectrum morphs from `colour` into the vowel:
# (colour, morph start, morph end, level at morph start). Morph times are
# seconds relative to the vowel onset. "i" is the palatal colour (strong 2nd
# harmonic plus a 2.6-3.6 kHz bump) and "r" the r-tap colour.
GLIDE_SHAPE: dict[str, tuple[str, float, float, float]] = {
    "y": ("i", -0.030, 0.030, 0.70),
    "w": ("u", -0.025, 0.025, 0.65),
    "ry": ("r", -0.020, 0.040, 0.48),
    "pal": ("i", 0.015, 0.085, 0.72),
}
PALATAL_GLIDE_LEAD = 0.010  # head start of the glide for voiced palatals
FRONT = {"a": 0.25, "i": 1.0, "u": 0.12, "e": 0.80, "o": 0.0}
R_CENTER = {"a": 1500.0, "i": 1950.0, "u": 1500.0, "e": 1650.0, "o": 1350.0}


def _rng(key: str, f0: float, tag: str) -> np.random.Generator:
    """Deterministic random stream for one part of one mora."""
    seed = [int(round(f0 * 10.0)), *key.encode("ascii"), *tag.encode("ascii")]
    return np.random.default_rng(np.random.SeedSequence(seed))


def onset_seconds(onset: str) -> float:
    """Seconds from the mora start to the vowel onset (0 for vowels and ん)."""
    return ONSET_SECS.get(onset, 0.0)


def _place(onset: str, vowel: str) -> float:
    """0 = back vowel colour, 1 = front vowel colour, for noise band centers."""
    return 0.88 if onset in PALATAL else FRONT[vowel]


# ---------------------------------------------------------------- spectra


def _low(f0: float, k_count: int, cutoff_hz: float, order: float = 2.5) -> np.ndarray:
    """Harmonic weights of a smooth low-pass (voiced murmur / pre-voicing)."""
    f = f0 * np.arange(1, k_count + 1, dtype=np.float64)
    return 1.0 / (1.0 + (f / cutoff_hz) ** order)


def _bump(f0: float, k_count: int, center_hz: float, width_hz: float, amount: float) -> np.ndarray:
    """Harmonic weights of a soft formant bump."""
    f = f0 * np.arange(1, k_count + 1, dtype=np.float64)
    return amount * np.exp(-0.5 * ((f - center_hz) / width_hz) ** 2)


def _nasal(f0: float, k_count: int, f2_hz: float = 0.0, f2_amount: float = 0.0) -> np.ndarray:
    """Dark nasal murmur: almost all energy below 1 kHz, optional soft F2 bump."""
    w = _low(f0, k_count, 300.0, order=3.0)
    if f2_amount > 0.0:
        w = w + _bump(f0, k_count, f2_hz, 350.0, f2_amount)
    return w


def _r_weights(f0: float, k_count: int, center_hz: float) -> np.ndarray:
    """Short voiced tap: weak low body with a formant near the tongue place."""
    f = f0 * np.arange(1, k_count + 1, dtype=np.float64)
    return 0.12 + np.exp(-0.5 * ((f - center_hz) / 420.0) ** 2)


def shaped_noise(n: int, rng: np.random.Generator, center_hz: float, width_oct: float) -> np.ndarray:
    """Unit-RMS noise in a smooth log-frequency band (width in octaves)."""
    spec = np.fft.rfft(rng.standard_normal(n))
    f = np.fft.rfftfreq(n, 1.0 / RATE)
    f[0] = 1.0
    gain = np.exp(-0.5 * (np.log2(f / center_hz) / width_oct) ** 2)
    gain *= f**2 / (f**2 + 150.0**2)  # no rumble below 150 Hz
    gain /= 1.0 + (f / 9000.0) ** 8  # stop above 9 kHz
    out = np.fft.irfft(spec * gain, n)
    return out / sv._rms(out)


# ---------------------------------------------------------------- envelopes


def _rise(t: np.ndarray, start: float, length: float) -> np.ndarray:
    """Raised-cosine ramp from 0 to 1 starting at `start`."""
    u = np.clip((t - start) / length, 0.0, 1.0)
    return 0.5 - 0.5 * np.cos(np.pi * u)


def _cons_fade(t: np.ndarray, t_v: float) -> np.ndarray:
    """1 before the vowel, then raised-cosine fade out over the vowel attack."""
    u = np.clip((t - t_v) / XFADE_SECS, 0.0, 1.0)
    return 0.5 + 0.5 * np.cos(np.pi * u)


def _env_rise(t: np.ndarray, t_v: float, rise: float) -> np.ndarray:
    """Rise from zero, hold, then fade out during the vowel's attack."""
    return _rise(t, 0.0, rise) * _cons_fade(t, t_v)


def _env_burst(t: np.ndarray, t0: float, t_v: float, attack: float, tau: float) -> np.ndarray:
    """Short attack from t0, then exponential decay (burst, aspiration, release)."""
    u = t - t0
    env = np.zeros_like(t)
    m = u >= 0.0
    uu = u[m]
    a = np.clip(uu / attack, 0.0, 1.0)
    env[m] = (0.5 - 0.5 * np.cos(np.pi * a)) * np.exp(-np.maximum(uu - attack, 0.0) / tau)
    return env * _cons_fade(t, t_v)


# ---------------------------------------------------------------- layers


def _layer(
    n: int,
    rng: np.random.Generator,
    env: np.ndarray,
    center_hz: float,
    width_oct: float,
    gain: float,
) -> np.ndarray:
    """Noise layer: RMS at envelope peak = gain * TARGET_RMS."""
    return shaped_noise(n, rng, center_hz, width_oct) * env * (gain * sv.TARGET_RMS)


def _voice(H: np.ndarray, env: np.ndarray, weights: np.ndarray, gain: float) -> np.ndarray:
    """Harmonic layer: RMS over the active part = gain * TARGET_RMS."""
    tone = weights @ (H * env[None, :])
    active = env >= 0.9 * float(env.max())
    r = sv._rms(tone[active])
    return tone * (gain * sv.TARGET_RMS / r) if r > 0.0 else tone


# ---------------------------------------------------------------- consonants


def _build_consonant(
    onset: str, vowel: str, f0: float, t: np.ndarray, t_v: float, rng: np.random.Generator, H: np.ndarray
) -> tuple[np.ndarray, np.ndarray]:
    """Voiced and noisy consonant layers over the whole unit timeline."""
    n = t.size
    k_count = H.shape[0]
    voice = np.zeros(n)
    noise = np.zeros(n)
    fr = _place(onset, vowel)

    if onset in ("k", "ky"):  # velar stop: closure, burst, aspiration
        closure = CLOSURE_SECS[onset]
        noise += _layer(n, rng, _env_burst(t, closure, t_v, 0.002, 0.006), 1400.0 + 1900.0 * fr, 0.80, 0.26)
        noise += _layer(n, rng, _env_burst(t, closure + 0.002, t_v, 0.006, 0.028), 1100.0 + 1700.0 * fr, 0.70, 0.20)
    elif onset == "t":  # alveolar stop
        closure = CLOSURE_SECS[onset]
        noise += _layer(n, rng, _env_burst(t, closure, t_v, 0.002, 0.006), 2500.0 + 600.0 * fr, 0.70, 0.24)
        noise += _layer(n, rng, _env_burst(t, closure + 0.002, t_v, 0.006, 0.024), 1900.0 + 600.0 * fr, 0.75, 0.18)
    elif onset in ("p", "py"):  # bilabial stop
        closure = CLOSURE_SECS[onset]
        noise += _layer(n, rng, _env_burst(t, closure, t_v, 0.002, 0.007), 1100.0 + 1000.0 * fr, 0.80, 0.26)
        noise += _layer(n, rng, _env_burst(t, closure + 0.002, t_v, 0.006, 0.028), 900.0 + 1000.0 * fr, 0.80, 0.17)
    elif onset in ("g", "gy", "d", "b", "by"):  # voiced stops: voice bar + weak burst
        if onset in ("g", "gy"):
            w = _low(f0, k_count, 300.0) + _bump(f0, k_count, 900.0 + 1500.0 * fr, 450.0, 0.30)
            center = 1100.0 + 1900.0 * fr
        elif onset == "d":
            w = _low(f0, k_count, 320.0) + _bump(f0, k_count, 2600.0, 700.0, 0.25)
            center = 2900.0 + 700.0 * fr
        else:
            w = _low(f0, k_count, 280.0) + _bump(f0, k_count, 900.0 + 600.0 * fr, 550.0, 0.30)
            center = 650.0 + 1000.0 * fr
        voice += _voice(H, _env_rise(t, t_v, 0.018), w, 0.18)
        noise += _layer(n, rng, _env_burst(t, t_v - VOICE_RELEASE_SECS, t_v, 0.002, 0.007), center, 0.80, 0.24)
    elif onset in ("z", "j"):  # voiced sibilants: buzz then frication
        w = _low(f0, k_count, 420.0) + 0.3 * _low(f0, k_count, 900.0)
        voice += _voice(H, _env_rise(t, t_v, 0.015), w, 0.16)
        if onset == "z":
            center, width, gain = 2900.0 + 400.0 * fr, 0.55, 0.32
        else:
            center, width, gain = 2500.0 + 300.0 * fr, 0.60, 0.34
        noise += _layer(n, rng, _env_burst(t, CLOSURE_SECS[onset], t_v, 0.004, 0.048), center, width, gain)
    elif onset in ("ch", "ts"):  # affricates: closure then sibilant release
        if onset == "ch":
            center, width, gain, tau = 2500.0 + 400.0 * fr, 0.60, 0.34, 0.050
        else:
            center, width, gain, tau = 2700.0 + 400.0 * fr, 0.55, 0.31, 0.042
        noise += _layer(n, rng, _env_burst(t, CLOSURE_SECS[onset], t_v, 0.004, tau), center, width, gain)
    elif onset in ("s", "sh", "h", "hy", "f"):  # fricatives
        env = _env_rise(t, t_v, 0.018)
        if onset == "s":
            c, wd, g = 2900.0 + 400.0 * fr, 0.50, 0.34
        elif onset == "sh":
            c, wd, g = 2600.0, 0.55, 0.36
        elif onset == "h":
            c, wd, g = 1200.0 + 1300.0 * fr, 0.80, 0.17
        elif onset == "hy":
            c, wd, g = 2700.0, 0.65, 0.18
        else:  # f in ふ: soft bilabial fricative
            c, wd, g = 1350.0, 0.60, 0.15
        noise += _layer(n, rng, env, c, wd, g)
    elif onset == "v":  # labiodental voiced fricative: soft buzz and air
        w = _low(f0, k_count, 340.0) + 0.25 * _low(f0, k_count, 800.0)
        voice += _voice(H, _env_rise(t, t_v, 0.015), w, 0.18)
        noise += _layer(n, rng, _env_rise(t, t_v, 0.014), 1300.0 + 700.0 * fr, 0.70, 0.22)
    elif onset in ("m", "n", "ny", "my"):  # nasals: dark voiced murmur
        if onset == "m":
            w, g = _nasal(f0, k_count), 0.52
        elif onset == "n":
            w, g = _nasal(f0, k_count, 1500.0, 0.10), 0.50
        elif onset == "ny":
            w, g = _nasal(f0, k_count, 2100.0, 0.10), 0.50
        else:
            w, g = _nasal(f0, k_count, 1200.0, 0.10), 0.50
        voice += _voice(H, _env_rise(t, t_v, 0.020), w, g)
    elif onset == "r":  # short voiced tap
        w = _r_weights(f0, k_count, R_CENTER[vowel])
        voice += _voice(H, _env_rise(t, t_v, 0.018), w, 0.26)
    else:
        raise ValueError(f"unknown onset {onset!r}")
    return voice, noise


# ---------------------------------------------------------------- moras


def _finish(samples: np.ndarray) -> np.ndarray:
    """Apply the peak cap shared with the vowel synth."""
    peak = float(np.max(np.abs(samples))) if samples.size else 0.0
    if peak > sv.PEAK:
        samples = samples * (sv.PEAK / peak)
    return samples


def _harmonic_bank(n: int, f0: float, key: str) -> np.ndarray:
    """Sine table (k rows) for one mora, seeded by its name."""
    phase = 2.0 * np.pi * np.cumsum(sv.pitch_curve(n, f0, _rng(key, f0, "pitch"))) / RATE
    k_count = len(sv.harmonic_amplitudes(f0, "a"))
    offsets = _rng(key, f0, "phase").uniform(0.0, 2.0 * np.pi, k_count)
    ks = np.arange(1, k_count + 1, dtype=np.float64)
    return np.sin(np.outer(ks, phase) + offsets[:, None])


def _synthesize_nasal(f0: float) -> np.ndarray:
    """Moraic nasal ん: a soft dark hum with the shared pitch motion."""
    n = int(round(N_SECS * RATE))
    H = _harmonic_bank(n, f0, "n")
    k_count = H.shape[0]
    env = sv.amplitude_envelope(n, _rng("n", f0, "amp"))
    weights = _nasal(f0, k_count, 1100.0, 0.05)
    tone = weights @ (H * env[None, :])
    r = sv._rms(tone)
    if r > 0.0:
        tone *= (0.72 * sv.TARGET_RMS) / r
    return _finish(tone)


def _glide_body(
    mora: Mora,
    f0: float,
    t_v: float,
    H: np.ndarray,
    C: np.ndarray,
    m0: float,
    m1: float,
    base: float,
    start: int,
) -> np.ndarray:
    """Voiced tone that starts at sample `start` and morphs from spectrum C to the vowel.

    `base` is the level at the start of the morph (1.0 = full vowel level);
    the tone's RMS from the vowel onset (t_v) on is TARGET_RMS.
    """
    n = H.shape[1]
    t = np.arange(n, dtype=np.float64) / RATE
    A = sv.harmonic_amplitudes(f0, mora.vowel)
    u = np.clip((t - m0) / (m1 - m0), 0.0, 1.0)
    morph = u * u * (3.0 - 2.0 * u)
    weights = C[:, None] * (1.0 - morph)[None, :] + A[:, None] * morph[None, :]
    env = np.zeros(n)
    env[start:] = sv.amplitude_envelope(n - start, _rng(mora.romaji, f0, "amp"))
    env = env * (base + (1.0 - base) * morph)
    tone = (weights * H * env[None, :]).sum(axis=0)
    idx_v = int(round(t_v * RATE))
    r = sv._rms(tone[idx_v:])
    if r > 0.0:
        tone *= sv.TARGET_RMS / r
    return tone


def _glide_colour(f0: float, k_count: int, colour: str) -> np.ndarray:
    """Harmonic weights at the start of a glide: a vowel, or the r tap."""
    if colour == "r":
        C = 0.6 * _r_weights(f0, k_count, 1900.0) + 0.4 * sv.harmonic_amplitudes(f0, "i")
        return C / float(np.max(C))
    return sv.harmonic_amplitudes(f0, colour)


def _synthesize_glide(mora: Mora, f0: float, t_v: float) -> np.ndarray:
    """y, w and ry: one voiced tone whose spectrum glides into the vowel."""
    n = int(round(t_v * RATE)) + int(round(VOWEL_SECS * RATE))
    H = _harmonic_bank(n, f0, mora.romaji)
    colour, m0, m1, base = GLIDE_SHAPE[mora.onset]
    C = _glide_colour(f0, H.shape[0], colour)
    return _finish(_glide_body(mora, f0, t_v, H, C, t_v + m0, t_v + m1, base, 0))


def synthesize_mora(romaji: str, f0: float = sv.PITCHES[sv.DEFAULT_PITCH]) -> np.ndarray:
    """One mora at pitch f0: consonant (if any) that flows into the vowel."""
    mora = MORA_BY_ROMAJI[romaji]
    if mora.onset == "N":
        return _synthesize_nasal(f0)
    if not mora.onset:  # vowel only: the same note as synth_voice, longer
        return sv.synthesize_note(mora.vowel, f0, VOWEL_SECS)
    t_v = onset_seconds(mora.onset)
    if mora.onset in GLIDES:
        return _synthesize_glide(mora, f0, t_v)

    idx_v = int(round(t_v * RATE))
    len_v = int(round(VOWEL_SECS * RATE))
    n = idx_v + len_v
    t = np.arange(n, dtype=np.float64) / RATE
    H = _harmonic_bank(n, f0, mora.romaji)
    voice, noise = _build_consonant(
        mora.onset, mora.vowel, f0, t, t_v, _rng(mora.romaji, f0, "cons"), H
    )

    if mora.onset in PALATAL_J and mora.vowel != "i":
        # kya, hyu, byo...: the consonant, then a short [j] glide into the vowel.
        colour, m0, m1, base = GLIDE_SHAPE["pal"]
        C = _glide_colour(f0, H.shape[0], colour)
        lead = int(round(PALATAL_GLIDE_LEAD * RATE)) if mora.onset in VOICED_PALATAL else 0
        body = _glide_body(mora, f0, t_v, H, C, t_v + m0, t_v + m1, base, idx_v - lead)
        return _finish(body + voice + noise)

    A = sv.harmonic_amplitudes(f0, mora.vowel)
    env_vowel = np.zeros(n)
    env_vowel[idx_v:] = sv.amplitude_envelope(len_v, _rng(mora.romaji, f0, "amp"))
    vowel = (A[:, None] * H * env_vowel[None, :]).sum(axis=0)
    r = sv._rms(vowel[idx_v:])
    if r > 0.0:
        vowel *= sv.TARGET_RMS / r
    return _finish(vowel + voice + noise)
