# NF-01: the eSpeak NG voice

NF-01 is a clean, dark, synthetic female voice made with eSpeak NG and the
voice recipe `nf01` in this folder. `python3 voice/build_espeak_bank.py`
builds the 107-mora NF-01 unit bank in five pitch layers (G#3, C4, E4, G#4,
C5) into `voice/bank/NF-01/` (not tracked by git, like the sine bank in
`voice/bank/Neutron/`). The bank has 535 wavs and takes about 80 MB.

## The recipe

`nf01` is an eSpeak NG voice variant for Japanese (`-v ja+nf01`). It sets:

- `pitch 218 218`: about 209 Hz (G#3) and no intonation (eSpeak's own pitch
  scale; 218 in that scale lands on G#3). For the other four layers the
  builder writes its own pitch value into this line (`271` for C4, `339` for
  E4, `424` for G#4, `532` for C5). eSpeak keeps the vowel formants when only
  its pitch changes, so every layer is the same voice at another pitch;
- `intonation 0`, no breath, no flutter, no roughness, no echo;
- formant adjustments for formants 0-8 and a dark tone curve (nothing above
  about 5 kHz), tuned towards the same vowel targets as the sine bank (see
  `voice/DESIGN.md`): strongest harmonic H5 for `a`, H2 for `i`, `u` and `e`,
  H4 for `o`; dark band shares close to the reference targets. The G#3 layer
  matches these targets except for `e` and `mo` (see Known limits); the
  higher layers use the same formants at their own pitch.

eSpeak NG is GPL-3.0, so this voice file (data for eSpeak) is GPL-3.0 as
well. The audio the builder makes with it is NF-01's own. No AquesTalk,
Defoko or other voicebank audio is used.

## Build

```
python3 voice/build_espeak_bank.py [out_dir] [--espeak /path/to/espeak-ng]
```

Needs `espeak-ng` (tested with 1.52.0) and NumPy. The builder copies the
system `espeak-ng-data` folder to a temporary folder, adds `nf01` as
`voices/!v/nf01`, and for each of the five pitch layers renders every mora of
`voice/synth_mora.py` with `-v ja+nf01 -s 100`. It writes a 48 kHz mono
16-bit unit bank to `voice/bank/NF-01/`: 535 wavs (base G#3 files
`<romaji>.wav`; the other layers `<romaji>_c4.wav`, `_e4`, `_g#4`, `_c5`),
`oto.ini` (UTF-8, 545 aliases; ぢ and づ share the じ and ず units),
`units.csv` (measured F0 per file, MIDI key, source tag; 545 rows) and
`character.yaml`. Each layer repeats the same kana aliases on its own wavs;
Neutron's own singer picks the layer with the nearest source pitch, so a
note from F#3 to D5 is shifted by at most about two semitones. Neutron's singer
reads the offset and the consonant column (as a cut from the end) and takes
the exact pitch from `units.csv`. `oto.ini` has the usual six UTAU-style
columns (alias, offset, consonant, cutoff, preutterance, overlap); the
cutoff, preutterance and overlap columns follow the UTAU / OpenUtau layout,
but OpenUtau and UTAU were not run to test them (they may want pitch suffixes
or one unit per alias for a multi-layer bank). Old UTAU expects a Shift-JIS
`oto.ini`, while this file is UTF-8.

## How a unit is made

Every pitch layer is made the same way from its own eSpeak render. eSpeak's
spoken mora is only the start. Its vowel rises, then fades out within
about a second, so the builder keeps the eSpeak render from the active start
to the vowel's loudest periodic frame, then continues the vowel with a
pitch-synchronous overlap-add loop of its own waveform (Hann grains of two
periods every period, read in period steps from eight periods around the
peak, phase aligned at the splice). The steady vowel body is 1.35 s (1.20 s
for ん); a 90 ms cosine fade closes the unit. Units are resampled 22.05 ->
48 kHz and normalised like the sine bank: vowel RMS 0.20, peak at or below
0.70.

eSpeak NG speaks りゃ, りゅ and りょ with a second vowel attached
(``r`_j'aa``, ``r`_j'au``, ``r`_j'ao``), which sounds like an extra mora. The
builder therefore sends these three as eSpeak phoneme input
(``[[r`_j'a]]``, ``[[r`_j'u]]``, ``[[r`_j'o]]``), which renders the single
mora. All other 104 moras are rendered from their plain kana.

The build stops without writing files if any unit fails its checks: a clipped
eSpeak render, silent or too-short audio, a sustained part whose 30 ms RMS
wobbles more than 4 %, pitch more than 2.5 % away from the layer's nominal
pitch, or a peak above 0.70.

## Known limits

- The five layers sit at G#3, C4, E4, G#4 and C5. A note from F#3 to D5 is
  shifted by at most about two semitones; notes outside that range are
  shifted further, and the singer's resampling then moves the formants as
  well. A note longer than the unit is stretched by Neutron's singer with a
  grain overlap-add loop (the steady vowel body is 1.35 s; 1.20 s for ん).
- At G#3, eSpeak's vowel `e` has H3 above H2 (the target has H2), so every
  `e` unit follows H3. In `mo`, H3 and H4 are nearly tied: H3 leads in the
  first part of the sustained vowel and H4 only just leads later (the target
  has H4). All other G#3 vowel units match their strongest-harmonic target.
- For consonant moras whose murmur is too vowel-like for the spectral onset
  detector (`mu`, `ra`, `ri`, `ru`, `ro`, `wa`), the oto consonant column
  uses 60 % of the way from the unit's active start to its vowel peak.
- The sound is eSpeak's formant synthesis: dark and clean, not a human voice.
- The eSpeak Japanese phoneme sources are not edited; only the voice variant
  settings above are used.
