# Neutron

A desktop editor for singing synthesis, written in Rust with egui. It edits
scores in the OpenUtau USTX format and can sing with two kinds of voicebank:

- **Unit banks** (UTAU / OpenUtau style: `oto.ini` + wavs), sung by Neutron's own
  concatenative singer. These need no external engine.
- **NEUTRINO voice libraries** (`p.bin` etc.), rendered by the NEUTRINO command
  line engine when one is available.

Neutron runs on Linux, Windows and macOS.

## Not included

This repository holds Neutron's own source code only. It does **not** contain,
and does not distribute:

- the NEUTRINO engine (`neutrino`, `musicXMLtoLabel`, CUDA/cuDNN libraries);
- any voicebank or voice library (Defoko, MERROW, SEVEN, ZUNDAMON and others).

Those files belong to their authors and keep their own licences. Get them from
the official NEUTRINO site (https://studio-neutrino.com/downloads/) or from
their own publishers, then add them in **Settings**.

## Build

```
cd app
cargo build --release
```

The binary is `app/target/release/neutron` (`neutron.exe` on Windows).

## First run

Put the editor in a folder of your choice. It keeps its `work/`, `output/`,
`models/` and `settings.json` next to itself unless you point it elsewhere.

Open **Settings** to set the engines and voices:

- **Engine** > *Add engine folder...*: pick the folder that has `neutrino` and
  `musicXMLtoLabel` (or its `bin` folder). Without an engine, unit banks still
  sing.
- **Voicebanks** > *Add voicebank...*: copy a voicebank into `models/`, or
  *Add voice folder...* to use a folder of voicebanks where it is.

Audio playback and MP3 export use `ffmpeg`/`ffplay`, and the keyboard strip
uses `pacat` on Linux when it is installed.

## Licence

Neutron's source is released under GPL-3.0 (see `LICENSE`). That covers this
code only, not NEUTRINO, its voice libraries or any third-party voicebank.
