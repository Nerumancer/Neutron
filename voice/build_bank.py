#!/usr/bin/env python3
"""Build the Neutron unit bank: wavs, oto.ini, units.csv and character.yaml.

Usage:
    python3 voice/build_bank.py [out_dir] [--pitch G#3|A3|C4|E4|A4|C5|E5|HZ]

Writes one wav per mora (`<romaji>.wav`), `oto.ini` (UTF-8, six UTAU-style
columns: alias, offset, consonant, cutoff, preutterance, overlap), `units.csv`
(file, alias, source pitch) and `character.yaml`. Old `*.wav` files in the
output folder are removed first, so a rebuilt bank has no stale units.

Default output: the G#3 bank (207.65 Hz, the reference pitch) goes to
`voice/bank/Neutron`; any other `--pitch` goes to `voice/bank/Neutron-<pitch>`
so it cannot overwrite the G#3 bank by accident.

The build also checks every contracted mora (kya, kyu, ... myo): it must start
with its [j] glide (an i-like colour) and must reach its vowel colour by 80 ms.
If that check fails, no files are written.

How the columns are read:
- Neutron's own singer reads offset and the consonant column (as a cut from
  the end) and takes the exact source pitch from units.csv;
- the cutoff (negative, from the end), preutterance and overlap columns
  follow the UTAU / OpenUtau layout; OpenUtau and UTAU were not run to test
  them, and old UTAU expects a Shift-JIS oto.ini while this file is UTF-8.
"""

from __future__ import annotations

import argparse
import math
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import synth_mora as sm
import synth_voice as sv

CUTOFF_MS = -120  # tail dropped in UTAU / OpenUtau: release plus a small margin
OVERLAP_MS = 10
VOWEL_PRE_MS = 25  # preutterance of a vowel-only unit
NASAL_PRE_MS = 30
PRE_LAG_MS = 20  # vowel onset sits this much after the preutterance

CHARACTER_YAML = (
    "name: Neutron\n"
    "author: Neutron project\n"
    "voice: adult synthetic voice (sine harmonics)\n"
    "web: https://github.com/Nerumancer/Neutron\n"
    "version: 0.1.0\n"
)


def midi_key(f0: float) -> int:
    return int(round(69.0 + 12.0 * math.log2(f0 / 440.0)))


# Plain (non-contracted) partner of each [j]-glide mora, for the glide check.
_PLAIN_PARTNER = {
    "kya": "ka", "kyu": "ku", "kyo": "ko",
    "gya": "ga", "gyu": "gu", "gyo": "go",
    "sha": "sa", "shu": "su", "sho": "so",
    "ja": "za", "ju": "zu", "jo": "zo",
    "cha": "ta", "chu": "tsu", "cho": "to",
    "nya": "na", "nyu": "nu", "nyo": "no",
    "hya": "ha", "hyu": "fu", "hyo": "ho",
    "bya": "ba", "byu": "bu", "byo": "bo",
    "pya": "pa", "pyu": "pu", "pyo": "po",
    "mya": "ma", "myu": "mu", "myo": "mo",
}
_GLIDE_BAND = (2600.0, 3600.0)  # the i-colour bump of the [j] glide


def _band_share(samples: np.ndarray, start: float, end: float) -> float:
    """Percent of the power in the glide band between start and end seconds."""
    seg = samples[int(round(start * sv.RATE)) : int(round(end * sv.RATE))]
    power = np.abs(np.fft.rfft(seg * np.hanning(seg.size))) ** 2
    freqs = np.fft.rfftfreq(seg.size, 1.0 / sv.RATE)
    lo, hi = _GLIDE_BAND
    return 100.0 * float(power[(freqs >= lo) & (freqs < hi)].sum() / (power.sum() + 1e-20))


def _check_palatal_glide(synth: dict[str, np.ndarray]) -> None:
    """Stop the build if a contracted mora lost its [j] glide or its vowel."""
    for name, plain in _PLAIN_PARTNER.items():
        m, p = sm.MORA_BY_ROMAJI[name], sm.MORA_BY_ROMAJI[plain]
        tm, tp = sm.onset_seconds(m.onset), sm.onset_seconds(p.onset)
        xm, xp = synth[name], synth[plain]
        early_m = _band_share(xm, tm + 0.005, tm + 0.031)
        early_p = _band_share(xp, tp + 0.005, tp + 0.031)
        if early_m < early_p + 0.25:
            raise SystemExit(
                f"{name}: [j] glide missing (2.6-3.6 kHz {early_m:.1f} % vs {plain} {early_p:.1f} %)"
            )
        late_m = _band_share(xm, tm + 0.080, tm + 0.105)
        late_p = _band_share(xp, tp + 0.080, tp + 0.105)
        if abs(late_m - late_p) > 0.5:
            raise SystemExit(
                f"{name}: glide does not settle to its vowel by 80 ms "
                f"({late_m:.1f} % vs {plain} {late_p:.1f} %)"
            )


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Build the Neutron unit bank (oto.ini + wavs)")
    parser.add_argument(
        "out_dir", nargs="?", help="output folder (default voice/bank/Neutron at G#3, else Neutron-<pitch>)"
    )
    parser.add_argument(
        "--pitch",
        default=sv.DEFAULT_PITCH,
        help=f"one of {', '.join(sv.PITCHES)} or a frequency in Hz (default {sv.DEFAULT_PITCH})",
    )
    args = parser.parse_args(argv[1:])

    label, f0 = sv.parse_pitch(args.pitch)
    root = Path(__file__).resolve().parent
    if args.out_dir:
        out = Path(args.out_dir)
    elif label == sv.DEFAULT_PITCH.lower():
        out = root / "bank" / "Neutron"
    else:
        out = root / "bank" / f"Neutron-{label}"
    out.mkdir(parents=True, exist_ok=True)
    for stale in out.glob("*.wav"):
        stale.unlink()

    synth = {mora.romaji: sm.synthesize_mora(mora.romaji, f0) for mora in sm.MORAS}
    _check_palatal_glide(synth)

    oto_lines: list[str] = []
    csv_rows: list[tuple[str, str]] = []
    seconds = 0.0
    for mora in sm.MORAS:
        wav = synth[mora.romaji]
        seconds += len(wav) / sv.RATE
        file = f"{mora.romaji}.wav"
        sv.write_wav(out / file, wav)
        if mora.onset == "N":
            cons, pre = 0, NASAL_PRE_MS
        elif not mora.onset:
            cons, pre = 0, VOWEL_PRE_MS
        else:
            cons = int(round(sm.onset_seconds(mora.onset) * 1000.0))
            pre = max(10, cons - PRE_LAG_MS)
        for kana in (mora.kana, *sm.EXTRA_ALIASES.get(mora.romaji, ())):
            oto_lines.append(f"{file}={kana},0,{cons},{CUTOFF_MS},{pre},{OVERLAP_MS}")
            csv_rows.append((file, kana))

    (out / "oto.ini").write_text("\n".join(oto_lines) + "\n", encoding="utf-8")
    key = midi_key(f0)
    csv_lines = ["file,alias,f0,key,src"]
    csv_lines += [f"{file},{alias},{f0:.2f},{key},synth" for file, alias in csv_rows]
    (out / "units.csv").write_text("\n".join(csv_lines) + "\n", encoding="utf-8")
    (out / "character.yaml").write_text(CHARACTER_YAML, encoding="utf-8")

    print(
        f"wrote {len(sm.MORAS)} moras ({len(oto_lines)} aliases, {seconds:.1f} s of audio) "
        f"at {label} ({f0:.2f} Hz) to {out}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
