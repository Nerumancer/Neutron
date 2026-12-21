# Neutron

A desktop editor for singing synthesis, written in Rust with egui. It edits
scores in the OpenUtau USTX format and can sing with three kinds of voicebank:

- **Unit banks** (UTAU / OpenUtau style: `oto.ini` + wavs), sung by Neutron's own
  formant-preserving singer, or by an external UTAU resampler when one is chosen
  or found (`moresampler.exe` through Wine on Linux and macOS, native
  `moresampler2`, or any other UTAU resampler). These need no external engine.
- **NEUTRINO voice libraries** (`p.bin` etc.), rendered by the NEUTRINO command
  line engine when one is available.
- **NNSVS models** (packed model folders with `config.yaml`, `qst.hed` and
  `*_model.pth`), rendered by the NNSVS-based engine, which Neutron can download
  and set up for you from **Settings > Engine**.

Neutron runs on Linux, Windows and macOS.

## Not included

This repository holds Neutron's own source code only. It does **not** contain,
and does not distribute:

- the NEUTRINO engine (`neutrino`, `musicXMLtoLabel`, CUDA/cuDNN libraries);
- the NNSVS-based engine: Neutron downloads it on demand from its own repository,
  [Nerumancer/NNSVS-BASED-ENGINE](https://github.com/Nerumancer/NNSVS-BASED-ENGINE)
  (GPL-3.0), into `engine/nnsvs/`;
- any voicebank or voice library (Defoko, MERROW, SEVEN, ZUNDAMON and others).

Those files belong to their authors and keep their own licences. Get NEUTRINO
voice libraries from the official NEUTRINO site
(https://studio-neutrino.com/downloads/) or from their publishers, and NNSVS
models from their trainers, then install them with the **Voicebank manager**
(**Tools > Voicebank manager…**).

## Build

```
cd app
cargo build --release
```

The binary is `app/target/release/neutron` (`neutron.exe` on Windows).

## First run

Put the editor in a folder of your choice. It keeps its `work/`, `output/`,
`models/` and `settings.json` next to itself unless you point it elsewhere.
A copy installed for the whole system (the Fedora RPM) keeps them in
`~/.local/share/neutron` instead, because `/usr/bin` is not writable.

Open **Settings** to set the engines and voices:

- **Engine** > *Download NNSVS engine*: fetches the NNSVS-based engine from its
  GitHub release, unpacks it into `engine/nnsvs/` and runs its setup. The first
  setup downloads a private Python 3.12 environment with CPU PyTorch and the
  engine packages (a few minutes, about 1.4 GB); later renders start at once.
  Press the button again to update the engine; the Python environment is kept.
- **Engine** > *Add engine folder...*: pick the folder that has `neutrino` and
  `musicXMLtoLabel` (or its `bin` folder), for example a NEUTRINO install.
  Without an engine, unit banks still sing.
- **Engine** > *Unit bank resampler*: choose a UTAU resampler program (or a
  folder of them), or press **Use built-in singer** to force Neutron's own
  singer. Left empty, Neutron looks in `resamplers/` next to the editor
  (created at startup) and in OpenUtau's `Resamplers` folder, and uses the
  resampler it finds there, or its own singer when there is none. **Auto-detect
  resampler** clears the forced built-in choice again. `.exe` files run through
  Wine on Linux and macOS; native programs such as
  [moresampler2](https://github.com/Astel123457/moresampler2/releases) run
  directly. The original `moresampler.exe` (0.8.4) is on BowlRoll
  (<https://bowlroll.net/file/139123>); put it and its folder's files into
  `resamplers/`. The resampler's analysis cache stays in `work/resampler/`.
- **Voicebank manager** (**Tools > Voicebank manager…**, or **Settings >
  Voicebanks > Voicebank manager…**): lists every voicebank OpenUtau style,
  with its icon or portrait, name, kind and metadata (`character.yaml` or
  `character.txt`: author, voice, web, version, image).
  - *Install folder…* copies a voicebank folder into `models/`; *Install
    .zip…* unpacks a downloaded voicebank archive into `models/` (a top folder
    or files at the root both work).
  - *Delete voicebank…* permanently removes an installed bank from `models/`
    after a confirmation.  Linked folders are never deleted.
  - *Link folder…* uses a folder of voicebanks where it is, without copying;
    *Rescan* looks for new or removed banks without a restart.
  - Each track's singer picker also has a search box, icons, and **+**,
    **Folder**, **Rescan** and **Manage…** buttons.

  A voicebank is a unit bank (`oto.ini` + wavs; CV and VCV aliases, UTAU
  offset/cutoff/preutterance/overlap rules), a NEUTRINO voice library
  (`p.bin`) or a packed NNSVS model folder (`config.yaml` + `qst.hed` +
  `acoustic_model.pth`); NNSVS recipes write such a folder at stage 99.  See
  the engine repository's `docs/VOICEBANKS.md` for how to train a voice model
  with NNSVS and install it in Neutron.

  `voice/` holds a complete original unit bank made from sine waves, with no
  recordings: `python3 voice/build_bank.py` builds 107 moras and `oto.ini` into
  `voice/bank/Neutron/`, and `voice/DESIGN.md` describes the voice and its
  measured targets. A second synthetic bank, **NF-01**, comes from eSpeak NG:
  the voice recipe is `voice/espeak/nf01` and `python3 voice/build_espeak_bank.py`
  builds 107 moras in five pitch layers (G#3 to C5) into `voice/bank/NF-01/`
  (needs `espeak-ng` on PATH); `voice/espeak/README.md` describes it.

Audio playback and MP3 export use `ffmpeg`/`ffplay`, and the keyboard strip
uses `pacat` on Linux when it is installed.

## Updates

Neutron updates itself from GitHub Releases:

- **Settings > Updates > Check now** asks GitHub for the latest release. When a
  newer version exists, **Download and install** fetches the build for your
  system, and **Restart and update** puts it in place and starts it again.
- Neutron also checks once at startup and shows an **Update available** button
  in the top bar when there is something new. Untick **Check at startup** in
  Settings to stop that.

An update replaces only the Neutron program. `settings.json`, `work/`,
`output/`, `models/`, voicebanks and the engine stay where they are. Save your
score before you restart to update.

A copy installed for the whole system (for example from the Fedora RPM) cannot
replace itself, because a normal user cannot write to `/usr/bin`. Settings >
Updates then points to the release page instead: download the new RPM and
install it the same way.

## NNSVS engine

The engine is a separate GPL-3.0 project,
[Nerumancer/NNSVS-BASED-ENGINE](https://github.com/Nerumancer/NNSVS-BASED-ENGINE).
It provides `bin/neutrino` and `bin/musicXMLtoLabel` with the same command
line Neutron uses for NEUTRINO, but renders packed NNSVS models with NNSVS and
the WORLD vocoder.  **Settings > Engine > Download NNSVS engine** downloads the
latest `nnsvs-engine.zip` release into `engine/nnsvs/` next to the editor,
keeps any existing `venv/` and `tools/`, and runs `bin/neutrino --setup`.

* Python 3.12 and the packages live in `engine/nnsvs/venv/`; nothing is
  installed system-wide.  If `uv` is not installed, the engine downloads it
  into `engine/nnsvs/tools/uv/`.
* The setup installs the CPU build of PyTorch.  `-m` (GPU) renders on the CPU
  when no CUDA build is present; the engine README shows how to add one.
* `NEUTRON_ENGINE_API` overrides the GitHub API root (for mirrors or tests).

## Prebuilt releases

Each tagged release has these builds attached:

- `neutron-linux-x86_64` (needs glibc 2.35 or newer: Ubuntu 22.04, Debian 12
  and newer)
- `neutron-<version>-1.x86_64.rpm` (Fedora and other RPM-based systems on
  x86-64)
- `neutron-windows-x86_64.exe`
- `neutron-macos-x86_64` (Intel)
- `neutron-macos-aarch64` (Apple Silicon)

Download the one for your system, put it in a folder and run it. On Linux and
macOS you may need `chmod +x <file>` first. The builds are not code-signed, so
the first time macOS may ask you to allow the file in System Settings >
Privacy & Security.

On Fedora, install the RPM instead. It adds **NEUTRON** to the application
menu with its icon, like any other app:

```
sudo dnf install ./neutron-0.2.301-1.x86_64.rpm
```

The RPM puts the program in `/usr/bin`, the menu entry in
`/usr/share/applications` and the icon in `/usr/share/icons`. To remove it,
run `sudo dnf remove neutron`. Your settings, voicebanks and renders are kept
in `~/.local/share/neutron` and are not removed with the package.

Audio playback and MP3 export use `ffmpeg`/`ffplay`. On Fedora, the Fedora
repositories carry `ffmpeg-free`; the full `ffmpeg` comes from RPM Fusion.

## Making a release

GitHub Actions builds and publishes the releases
(`.github/workflows/release.yml`). The tag is `v` plus the version in
`app/Cargo.toml`:

1. Change `version` in `app/Cargo.toml`, for example to `0.2.301`.
2. Commit the change and push it.
3. Tag the commit and push the tag:

   ```
   git tag v0.2.301
   git push origin v0.2.301
   ```

The workflow checks that the tag matches `app/Cargo.toml`, builds all four
binaries and publishes them as a GitHub Release. Running the workflow by hand
builds the binaries without publishing a release.

## Licence

Neutron's source is released under GPL-3.0 (see `LICENSE`). That covers this
code only, not NEUTRINO, its voice libraries or any third-party voicebank.
