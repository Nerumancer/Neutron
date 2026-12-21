# The Neutron voice

An original synthetic singing voice, built from scratch. No recordings of
people and no real singer: every sample is made from sine waves, in the spirit
of Adachi Rei (足立レイ). The timbre target is the vowel sound of the free UTAU
bank Defoko VCV (in OpenUtau at
`~/.local/share/OpenUtau/Singers/DefokoVCV`): warm, dark, a
little buzzy and cute. We only measure Defoko to set our vowel spectra; no
Defoko audio goes into our samples. Our version should be smoother than
Defoko: clean, steady, gently moving pitch and equal loudness.

## Rules

- No real recordings, no voice provider, no child voice. The voice is an adult,
  artificial character.
- Original samples: no audio from Defoko or any other voicebank is copied.
  Only measured numbers (pitch, harmonic levels) guide the synth.
- If a real singer ever joins a project, it is a consenting adult with a
  written licence. Default: nothing real.

## What Defoko VCV is like (measured)

Defoko VCV is a 44.1 kHz, mono, 16-bit UTAU bank recorded at about 208.5 Hz
(G#3). The vowel-only files (`_a_u_e_i_a_a.wav`, `_i_e_o_u_i_i.wav`,
`_e_a_i_o_e_e.wav`, `_o_i_u_a_o_o.wav`, `_u_o_a_e_u_u.wav`) hold 6 vowels
each, about 0.5 s per vowel. Measured by `voice/measure_defoko.py` on the
steady part of those 6 notes per vowel:

- Pitch: 207.7-208.7 Hz per vowel (mean about 208.5 Hz), steady, no vibrato.
- Spectrum: dark and band-limited. Below 1 kHz / 1-2 kHz / 2-4 kHz / 4-8 kHz
  energy shares: a 31 / 64 / 4.1 / 0.4 %, i 94 / 0.1 / 5.7 / 0.6 %,
  u 96 / 3.7 / 0.6 / 0.1 %, e 88 / 1.0 / 10.6 / 0.9 %, o 88 / 11.3 / 0.4 /
  0.1 %. Nothing is left above about 5-6 kHz (8-12 kHz = 0.0 %).
- Noise: in-band harmonic-to-noise about 19-29 dB (a 19, i 23, u 29, e 23,
  o 25).
- Harmonic levels (k = 1..24 at F0 about 208 Hz, dB over the strongest
  harmonic): the vowel fingerprints. The strongest harmonic is H5 (1042 Hz)
  for a, H2 (417 Hz) for i, u and e, and H4 (834 Hz) for o. The table is the
  mean energy over the six notes per vowel, with each harmonic read at the
  note's own F0. It sits in `VOWEL_HARMONICS_DB` in `synth_voice.py`, and
  `voice/measure_defoko.py` prints it again.
- Formants (rough, from LPC): a F1 about 1.05-1.1 kHz with an upper peak near
  3.9 kHz; u 400 / 1700 / 3400 Hz; e 420 / 2700 / 3880 Hz; i 360 / 3090 /
  3770 Hz; o 535 / 990 / 3935 Hz. i, u and e are dominated by H1 and H2; o
  by H2-H4.

## Sound target

- Close to Defoko's vowels: the same 24-harmonic spectra, the same dark band
  (nothing above about 5 kHz at G#3), sung at G#3 (207.65 Hz, the reference
  pitch) by default.
- Smoother than Defoko: clean attack and release, equal loudness for all
  vowels, gentle pitch motion, no clicks and no clipping.
- No added noise: the tone is pure sine harmonics, so nothing hisses between
  them. Version 3 had light breath noise (about 23 dB under the tone,
  250-4500 Hz); it sounded noisy by ear, so version 4 removes it.
- 48 kHz, mono, 16-bit WAV.
- Bars, checked on the sustained part at G#3:
  - harmonics within 30 dB of the strongest match the Defoko target table
    within 1 dB (faint harmonics: within 1.1 dB);
  - less than 0.5 % of the energy sits above 5 kHz;
  - the gaps between harmonics stay empty: noise there is more than 65 dB
    below the harmonics at G#3;
  - energy shares stay close to Defoko's (see the table below);
  - the five vowels have clearly different spectra;
  - pitch moves gently like a singer's: about -30 cents scoop at the start,
    slow random drift (about 2 cents RMS), vibrato of 12 cents at 5.4 Hz
    after 0.22 s;
  - all five notes have the same loudness (RMS about -14.0 dBFS, peak at or
    below -3.1 dBFS).

| vowel | strongest harmonic | Defoko <1k / 1-2k / 2-4k / 4-8k | ours at G#3 <1k / 1-2k / 2-4k / 4-8k |
|-------|-------------------|---------------------------------|---------------------------------------|
| a | H5 (1042 Hz) | 31 / 64 / 4.1 / 0.4 % | 36 / 62 / 2.0 / 0.1 % |
| i | H2 (417 Hz) | 94 / 0.1 / 5.7 / 0.6 % | 97 / 0.1 / 3.0 / 0.2 % |
| u | H2 (417 Hz) | 96 / 3.7 / 0.6 / 0.1 % | 97 / 2.4 / 0.3 / 0.0 % |
| e | H2 (417 Hz) | 88 / 1.0 / 10.6 / 0.9 % | 93 / 0.8 / 6.2 / 0.3 % |
| o | H4 (834 Hz) | 88 / 11.3 / 0.4 / 0.1 % | 90 / 10.0 / 0.1 / 0.0 % |

The small differences come from our cut at 24 harmonics (5 kHz ceiling) and
the spread between Defoko's own six notes (for example, the 2-4 kHz share of
her e ranges from 6 to 21 %). At higher pitches (A4, C5, ...) the 24-harmonic
pattern shifts with the pitch, so the formants follow the note as they do
when Defoko VCV is resampled. This keeps the
vowel body at every pitch.

## How the sound is made

Additive synthesis in Python (`synth_voice.py`):

- 24 sine harmonics, k * F0. The amplitude of each harmonic is 10^(dB/20)
  from `VOWEL_HARMONICS_DB`: the mean energy level of that harmonic in
  Defoko's six steady vowel notes, in dB relative to the strongest harmonic
  (printed by `measure_defoko.py`). Because the table is indexed by harmonic
  number, it shifts with F0.
- Seeded random phases for the harmonics: the spectrum is the same, but the
  waveform is soft, not a sharp buzz.
- Pitch life: -30 cent scoop (settles in about 0.1 s), slow random drift
  (about 2 cents RMS), 12 cent vibrato at 5.4 Hz that fades in after 0.22 s,
  with a small depth wobble. Seeded, so every run gives the same files.
- Envelope: 40 ms raised-cosine attack, 100 ms release, 5 % swell, 1 %
  shimmer. Loudness is matched (same RMS) and the peak is capped at 0.70.
- The output is 48 kHz, 16-bit, but the sound stops at about 5 kHz at G#3,
  the same dark ceiling as Defoko.

## The mora bank (`voice/bank/Neutron`)

107 moras cover almost every Japanese lyric, plus the /v/ sound of foreign
words:

- Gojuon (46): a i u e o; ka ki ku ke ko; sa shi su se so; ta chi tsu te to;
  na ni nu ne no; ha hi fu he ho; ma mi mu me mo; ya yu yo; ra ri ru re ro;
  wa wo; n.
- Voiced (18): ga gi gu ge go; za ji zu ze zo; da de do; ba bi bu be bo.
- Semi-voiced (5): pa pi pu pe po.
- V row (5): va vi vu ve vo (ヴァ ヴィ ヴ ヴェ ヴォ): the /v/ sound of
  foreign words, such as Russian В in Voroshilov.
- Contracted sounds (33): kya kyu kyo; gya gyu gyo; sha shu sho; ja ju jo;
  cha chu cho; nya nyu nyo; hya hyu hyo; bya byu byo; pya pyu pyo; mya myu myo;
  rya ryu ryo.

Each file `voice/bank/Neutron/<romaji>.wav` is one sung unit at G#3: the
consonant, then through a 40 ms crossfade the same sine-harmonic vowel as
`synth_voice.py` (1.35 s of vowel so held notes stay in the vowel). `n.wav`
(ん) is a 1.2 s dark nasal hum. The five vowel-only files use the same method
as the vowel samples, only longer.

Consonants (`voice/synth_mora.py`) are sine waves and shaped noise, built
after numbers measured on Defoko VCV's consonant rows (band centers, lengths,
levels relative to the vowel; no Defoko audio is copied). Noise stays under
about 9 kHz and takes the colour of the next vowel; front vowels pull the band
up, as in Defoko.

- Voiceless stops k, t, p (and ky, py): 28-40 ms closure, burst, aspiration.
  Voiced stops g, d, b (and gy, by): low voice bar plus a short burst.
- Fricatives s, sh, h, hy, f: band noise, 80-105 ms. Affricates ch, ts:
  closure then sibilant release. Voiced sibilants z, j: buzz then frication.
  v: labiodental voiced fricative, 70 ms: low buzz plus a soft air band that
  sits near 1.0-1.5 kHz and moves with the vowel.
- Nasals m, n, ny, my: dark voiced murmur about 5-7 dB under the vowel.
  r: short soft tap. y, w, ry: voiced glide that morphs from an i/u-like
  spectrum into the vowel. ん: steady nasal hum.

Contracted sounds (kya, kyu, kyo, ... myo): after the consonant comes a short
[j] glide, so kyu is k + a short i-like glide + u, not k + u. The glide has
the harmonic colour of the i vowel (strong 2nd harmonic and a 2.6-3.6 kHz
bump), starts at 72 % level and morphs into the next vowel from 15 ms to
85 ms after the vowel onset; for voiced palatals (gy, by, j, ny, my) it
starts 10 ms earlier so the voice bar or murmur does not hide it. shi, chi
and ji already have vowel i and need no glide; rya, ryu and ryo glide through
the r tap (as do y and w).

Checked on the bank at G#3:

- 107 wavs, 109 aliases, 151.4 s (2.5 min) of audio, 48 kHz mono 16-bit, same
  files on every run;
- vowel part of every unit: RMS 0.20 (-14.0 dBFS); vowel-only units equal
  `synth_voice.py` notes;
- consonant part: RMS -21 to -3 dB under the vowel (class means -20 to
  -5 dB; Defoko rows: about -24 to -1 dB); nasal murmur 95-100 % and y/w
  glides 97 % under 1 kHz; sibilants s, sh, ch, ts mostly 2-4 kHz
  (68-86 %), centroids 2.8-3.4 kHz; v -11.2 to -11.7 dB under the vowel,
  centroid 1.0-1.5 kHz; ん -2.9 dB under the vowel, 98 % under 1 kHz;
- contracted sounds: in the first 26 ms after vowel onset the 2.6-3.6 kHz
  (i colour) share of the glide is 0.9-1.4 % for ny, my, 1.8-2.8 % for by,
  ky, gy, py, 2.1-2.5 % for j, 3.5-3.7 % for ch, 5.5-9.3 % for hy and
  11.4-23.9 % for sh (their fricative noise sits in that band too: su is
  11.2 %); plain stops 0.0-0.3 % (kyu 2.7 % vs ku 0.2 %); 80-105 ms after
  vowel onset every contracted mora matches its plain vowel within 0.25 %;
- the build checks this: `build_bank.py` stops without writing files if a
  contracted mora has no [j] glide or has not reached its vowel by 80 ms;
- no clips, zero edges, largest peak 0.655 (-3.7 dBFS);
- Neutron's `--audit` passes: 107 files, 109 aliases, 107 units, 48 kHz mono,
  no clipping. All 25 of its 25 phonemes are present (v comes from the v row);
- Neutron's own singer (`--sing`) sings all 107 moras with 0 missing notes and
  no silent note; a 20-note demo phrase has pitch error under 3 cents; あ and
  か on a scale from D#3 to C5 stay within 3.5 cents.

Bank files: `oto.ini` (UTF-8; alias, offset, consonant, cutoff, preutterance,
overlap: the UTAU/OpenUtau layout; Neutron's singer reads offset and the
consonant column as a tail cut), `units.csv` (exact source pitch per file and
alias) and `character.yaml` (name Neutron). Aliases are kana; ぢ and づ share
the じ and ず files. Neutron's kana table includes ゔ (ヴ), so kana lyrics
(ヴォ ロ シ イ ロ フ) and romaji lyrics (vo ro shi i ro fu) give the same
render there, and typing romaji in the editor (va vi vu ve vo) gives ゔぁ
ゔぃ ゔ ゔぇ ゔぉ. A long-vowel mark ー on its own note works in the editor
(it repeats the vowel) but not in raw UST input for `--sing`: write the vowel
kana there (シ イ for シー). Only Neutron was tested; OpenUtau and UTAU were
not run (old UTAU also wants a Shift-JIS `oto.ini`). Known singer limit: when
a note is longer than its unit, Neutron stretches it and the pitch wobbles
about ±15 cents; that is the singer, not the bank.

## Status

- Done: five vowels (`a`, `i`, `u`, `e`, `o`) plus `vowels.wav` (all five in a
  row), rendered at G#3 (default), A4 and C5 into `voice/samples/<pitch>/`
  (not tracked by git). Version 4: timbre is built from Defoko VCV's measured
  vowel harmonic levels (mean energy over six notes per vowel, printed by
  `measure_defoko.py`), in a dark 5 kHz band at G#3, with natural pitch
  motion and soft harmonic phases. No noise is added: the light breath of
  version 3 sounded noisy by ear, so it is removed.
- Done: the full mora bank (`voice/bank/Neutron`, not tracked by git): 107
  moras (with the v row va vi vu ve vo) and their consonants, `oto.ini`,
  `units.csv` and `character.yaml`, built by `build_bank.py` and sung by
  Neutron's unit-bank singer today.
- Next: listen to the bank (vowels and consonants) and tune by ear; then the
  trainer, then a corpus rendered from this bank with known scores (exact
  labels) to train the neural NNSVS voice.

## Run

```
python3 voice/synth_voice.py [out_dir] [--pitch G#3|A3|C4|E4|A4|C5|E5|HZ]
python3 voice/build_bank.py [out_dir] [--pitch G#3|A3|C4|E4|A4|C5|E5|HZ]
python3 voice/measure_defoko.py [defoko_dir]
app/target/release/neutron --audit voice/bank/Neutron
app/target/release/neutron --sing voice/bank/Neutron score.ust out.wav
```

Needs Python 3 and NumPy. Without arguments `synth_voice.py` writes the G#3
set to `voice/samples/g#3/`; `--pitch A4` writes the A4 set to
`voice/samples/a4/` and `--pitch C5` the C5 set to `voice/samples/c5/`.
`build_bank.py` writes the bank to `voice/bank/Neutron/` at G#3; another
`--pitch` goes to `voice/bank/Neutron-<pitch>/` (for example `Neutron-a4`),
and an explicit `out_dir` is used as given. `measure_defoko.py` reads
`~/.local/share/OpenUtau/Singers/DefokoVCV` by default, writes nothing, and
prints the vowel table and energy shares.
