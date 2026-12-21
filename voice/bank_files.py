#!/usr/bin/env python3
"""Shared writer for Neutron unit banks: wavs, oto.ini, units.csv, character.yaml.

Both builders use it: `build_bank.py` (sine bank) and `build_espeak_bank.py`
(NF-01 bank). A bank has one wav per mora of `synth_mora.MORAS` per pitch
layer plus one alias line per kana spelling in `oto.ini` (UTF-8, six UTAU-style
columns: alias, offset, consonant, cutoff, preutterance, overlap). A single
layer is a bank at one pitch; extra layers repeat the same aliases for more
wavs at other pitches, and Neutron's singer picks the nearest source pitch.

How the columns are read (UTAU / OpenUtau layout):
- offset, consonant, cutoff, preutterance and overlap, all in ms;
- the cutoff is positive and cuts that many ms off the end of the file (the
  unit keeps its release margin); the cut is a plain file-end cut, so the
  same value holds for every pitch layer;
- units.csv carries the exact source pitch per alias; old UTAU expects a
  Shift-JIS oto.ini while this file is UTF-8.
"""

from __future__ import annotations

import math
import sys
import wave
from dataclasses import dataclass
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import synth_mora as sm

CUTOFF_MS = 120  # UTAU cutoff: positive cuts this many ms off the file end (release margin)
OVERLAP_MS = 10
VOWEL_PRE_MS = 25  # preutterance of a vowel-only unit
NASAL_PRE_MS = 30
PRE_LAG_MS = 20  # vowel onset sits this much after the preutterance


@dataclass(frozen=True)
class Unit:
    """One finished mora: its samples and what the oto.ini / units.csv need."""

    samples: np.ndarray
    f0: float  # source pitch in Hz
    onset_ms: int  # vowel onset for consonant moras; unused for vowels and ん


def midi_key(f0: float) -> int:
    return int(round(69.0 + 12.0 * math.log2(f0 / 440.0)))


def oto_columns(mora: sm.Mora, onset_ms: int) -> tuple[int, int]:
    """(consonant, preutterance) columns of oto.ini for one mora."""
    if mora.onset == "N":
        return 0, NASAL_PRE_MS
    if not mora.onset:
        return 0, VOWEL_PRE_MS
    cons = int(onset_ms)
    return cons, max(10, cons - PRE_LAG_MS)


def write_wav(path: Path, samples: np.ndarray, rate: int) -> None:
    pcm = np.clip(np.round(samples * 32767.0), -32768, 32767).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())


Layer = tuple[str, dict[str, Unit]]  # (file-name suffix, units by mora)


def write_bank(
    out: Path,
    layers: list[Layer] | tuple[Layer, ...],
    *,
    src: str,
    character_yaml: str,
    rate: int = 48_000,
) -> tuple[int, float]:
    """Write the bank files into `out`; returns (alias count, seconds of audio).

    `layers` holds one `(suffix, units)` pair per pitch layer: the first layer
    usually has suffix `""` (`a.wav`), a later layer e.g. `"_c4"`
    (`a_c4.wav`).  Every layer gives one `oto.ini` line and one `units.csv`
    row per alias, with the same alias text.  Old `*.wav` files in `out` are
    removed first, so a rebuilt bank has no stale units.
    """
    if not layers:
        raise ValueError("a bank needs at least one layer")
    out.mkdir(parents=True, exist_ok=True)
    for stale in out.glob("*.wav"):
        stale.unlink()

    oto_lines: list[str] = []
    csv_lines: list[str] = ["file,alias,f0,key,src"]
    seconds = 0.0
    for suffix, units in layers:
        for mora in sm.MORAS:
            unit = units[mora.romaji]
            file = f"{mora.romaji}{suffix}.wav"
            write_wav(out / file, unit.samples, rate)
            seconds += len(unit.samples) / rate
            cons, pre = oto_columns(mora, unit.onset_ms)
            key = midi_key(unit.f0)
            for kana in (mora.kana, *sm.EXTRA_ALIASES.get(mora.romaji, ())):
                oto_lines.append(f"{file}={kana},0,{cons},{CUTOFF_MS},{pre},{OVERLAP_MS}")
                csv_lines.append(f"{file},{kana},{unit.f0:.2f},{key},{src}")

    (out / "oto.ini").write_text("\n".join(oto_lines) + "\n", encoding="utf-8")
    (out / "units.csv").write_text("\n".join(csv_lines) + "\n", encoding="utf-8")
    (out / "character.yaml").write_text(character_yaml, encoding="utf-8")
    return len(oto_lines), seconds
