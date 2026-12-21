//! WAV reading/writing, mono mixing and subprocess playback (no ALSA dev headers
//! on this system, so audio goes out through ffplay/paplay instead of cpal).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Rate the backing tracks are sampled at for the faint peaks drawn behind the
/// notes: low enough to stay small, high enough to keep the shape.
pub const PEAK_RATE: u32 = 8000;

/// Samples of near-silence at the start of `s`, capped at 150 ms: anything
/// longer is a real rest in the score and must stay where it is. Both the
/// engine and a unit bank open a phrase with a short lead of their own, and
/// leaving it in made every sung note land a little after its beat.
pub fn leading_silence(s: &[f32], rate: u32) -> usize {
    let cap = (rate as usize / 1000) * 150;
    let win = (rate as usize / 250).max(8);
    let peak = s.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    if peak <= 0.0 || s.len() < win {
        return 0;
    }
    let thr = peak * 0.04;
    let mut i = 0;
    while i + win <= s.len().min(cap) {
        let rms = (s[i..i + win].iter().map(|v| v * v).sum::<f32>() / win as f32).sqrt();
        if rms >= thr {
            return i;
        }
        i += win / 4;
    }
    0
}

/// Decode a wav to mono float samples at its own sample rate.
pub fn read_wav_native(path: &Path) -> Option<(Vec<f32>, u32)> {
    let mut r = hound::WavReader::open(path).ok()?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let mut mono: Vec<f32> = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Float => {
            let mut it = r.samples::<f32>();
            loop {
                let mut acc = 0.0;
                let mut n = 0;
                for _ in 0..ch {
                    match it.next() {
                        Some(Ok(v)) => {
                            acc += v;
                            n += 1;
                        }
                        _ => break,
                    }
                }
                if n == 0 {
                    break;
                }
                mono.push(acc / n as f32);
            }
        }
        hound::SampleFormat::Int => {
            let bits = spec.bits_per_sample;
            let shift = if bits > 16 { bits - 16 } else { 0 };
            let mut it = r.samples::<i32>();
            loop {
                let mut acc = 0i64;
                let mut n = 0;
                for _ in 0..ch {
                    match it.next() {
                        Some(Ok(v)) => {
                            acc += (v >> shift) as i64;
                            n += 1;
                        }
                        _ => break,
                    }
                }
                if n == 0 {
                    break;
                }
                mono.push((acc / n) as f32 / 32768.0);
            }
        }
    }
    Some((mono, spec.sample_rate))
}

pub fn read_wav_mono(path: &Path, target: u32) -> Option<Vec<f32>> {
    let (mut mono, rate) = read_wav_native(path)?;
    if rate != target && !mono.is_empty() {
        mono = resample_sinc(&mono, rate, target);
    }
    Some(mono)
}

/// Band-limited windowed-sinc resampling, used whenever a wav is decoded at
/// another rate. Upsampling with linear interpolation left images that colour
/// a sample before a singer repeats it; 33 taps are cheap enough to run once
/// per file.
pub fn resample_sinc(src: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || src.is_empty() {
        return src.to_vec();
    }
    const HALF: i64 = 16;
    const PHASES: usize = 256;
    const TAPS: usize = (2 * HALF + 1) as usize;
    let step = from as f64 / to as f64;
    let n = (src.len() as f64 / step) as usize;
    let cutoff = (to as f64 / from as f64).min(1.0) * 0.96;
    let mut table = vec![0.0f32; PHASES * TAPS];
    for ph in 0..PHASES {
        let frac = ph as f64 / PHASES as f64;
        let mut sum = 0.0;
        for j in -HALF..=HALF {
            let x = (j as f64 - frac) / HALF as f64;
            if x.abs() >= 1.0 {
                continue;
            }
            let t = (j as f64 - frac) * cutoff;
            let sinc = if t.abs() < 1e-12 {
                1.0
            } else {
                (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t)
            };
            let w = sinc * cutoff * (0.5 + 0.5 * (std::f64::consts::PI * x).cos());
            table[ph * TAPS + (j + HALF) as usize] = w as f32;
            sum += w;
        }
        for w in table[ph * TAPS..(ph + 1) * TAPS].iter_mut() {
            *w /= sum as f32;
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 * step;
        let i0 = pos.floor() as i64;
        let ph = (((pos - i0 as f64) * PHASES as f64) as usize).min(PHASES - 1);
        let row = &table[ph * TAPS..(ph + 1) * TAPS];
        let mut acc = 0.0f32;
        for (k, w) in row.iter().enumerate() {
            let idx = i0 + k as i64 - HALF;
            if idx >= 0 && (idx as usize) < src.len() {
                acc += src[idx as usize] * w;
            }
        }
        out.push(acc);
    }
    out
}

pub fn write_wav(path: &Path, samples: &[f32], rate: u32) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.write_sample(v).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}

/// A short synth blip at a MIDI pitch, for auditioning a note in the editor.
/// Cheap and immediate: no engine call, no GPU, no model load.
pub fn write_synth_note(path: &Path, midi: i32, secs: f64) -> Result<(), String> {
    const RATE: f64 = 48000.0;
    let freq = 440.0 * 2f64.powf((midi.clamp(12, 108) as f64 - 69.0) / 12.0);
    let n = (secs.clamp(0.06, 1.2) * RATE) as usize;
    let attack = (0.006 * RATE) as usize;
    let mut samples: Vec<f32> = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / RATE;
        let mut v = 0.0;
        for (k, amp) in [(1.0, 1.0), (2.0, 0.32), (3.0, 0.16), (4.0, 0.07)] {
            v += amp * (std::f64::consts::TAU * freq * k * t).sin();
        }
        let a = if i < attack {
            i as f64 / attack.max(1) as f64
        } else {
            1.0
        };
        let decay = 1.0 - i as f64 / n as f64;
        samples.push((v * 0.2 * a * decay * decay) as f32);
    }
    write_wav(path, &samples, 48000)
}

/// The engine writes a default pitch (~110 Hz) for silent phrases instead of 0,
/// so gate the curve with the rendered audio energy to show only sung frames.
pub fn gate_f0(f0: &mut [f32], wav: &Path) {
    let Some(sig) = read_wav_mono(wav, 48000) else {
        return;
    };
    let hop = 480usize; // 10 ms frames
    for (i, v) in f0.iter_mut().enumerate() {
        let a = i * hop;
        if a >= sig.len() {
            *v = 0.0;
            continue;
        }
        let b = (a + hop).min(sig.len());
        let sum: f32 = sig[a..b].iter().map(|x| x * x).sum();
        let rms = (sum / (b - a) as f32).sqrt();
        if rms < 0.004 {
            *v = 0.0;
        }
    }
    // drop single-frame octave/onset jumps so the curve reads cleanly
    let mut prev = 0.0f32;
    for v in f0.iter_mut() {
        if *v > 0.0 {
            if prev > 0.0 && (12.0 * (*v / prev).log2()).abs() > 9.0 {
                *v = 0.0;
                continue;
            }
            prev = *v;
        }
    }
}

pub fn read_f0(path: &Path) -> Option<Vec<f32>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 4 {
        return None;
    }
    let n = bytes.len() / 4;
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let b = &bytes[i * 4..i * 4 + 4];
        v.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    }
    Some(v)
}

pub fn decode_via_ffmpeg(src: &Path, dst: &Path) -> Option<()> {
    let st = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(src)
        .args(["-ac", "1", "-ar", "48000"])
        .arg(dst)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if st.success() {
        Some(())
    } else {
        None
    }
}

pub fn wav_duration(path: &Path) -> f64 {
    match hound::WavReader::open(path) {
        Ok(r) => {
            let spec = r.spec();
            r.duration() as f64 / spec.sample_rate as f64
        }
        Err(_) => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_synth_sounds_at_once_and_switching_keys_never_steps_the_waveform() {
        let mut s = SynthState::default();
        s.note_on(60);
        let mut peak = 0.0f32;
        for _ in 0..2400 {
            peak = peak.max(s.next_sample().abs());
        }
        assert!(peak > 0.05, "a pressed key made no sound: peak {peak}");
        let mut prev = s.next_sample();
        let mut jump = 0.0f32;
        for midi in [62, 64, 65, 67, 69] {
            s.note_on(midi);
            for _ in 0..96 {
                let v = s.next_sample();
                jump = jump.max((v - prev).abs());
                prev = v;
            }
        }
        assert!(jump < 0.08, "switching keys clicked: step of {jump}");
        assert!(!s.voices.is_empty(), "the new key was never voiced");
    }

    #[test]
    fn releasing_the_key_fades_the_synth_to_silence() {
        let mut s = SynthState::default();
        s.note_on(69);
        for _ in 0..4800 {
            s.next_sample();
        }
        assert_eq!(s.silent, 0, "a held key counted as silent");
        s.note_off();
        // 200 ms is plenty for a ~60 ms release to be gone
        for _ in 0..9600 {
            s.next_sample();
        }
        assert!(s.voices.is_empty(), "the released voice never died");
        let mut tail = 0.0f32;
        for _ in 0..1200 {
            tail = tail.max(s.next_sample().abs());
        }
        assert!(tail < 0.0001, "the release never reached silence: {tail}");
        assert!(s.silent > 0, "a silent synth never counts itself idle");
    }

    /// Plays a real key through the real audio device. Ignored by default
    /// because a test run must not make noise; run it by hand to check the
    /// keyboard instrument end to end.
    #[test]
    #[ignore = "plays to the speakers"]
    fn the_keyboard_probe_reaches_the_speakers() {
        let mut g = Glide::default();
        assert!(g.note_on(69), "the stream did not start");
        std::thread::sleep(std::time::Duration::from_millis(1200));
        assert!(g.running(), "the player died while the key was held");
        g.note_off();
        std::thread::sleep(std::time::Duration::from_millis(300));
        g.stop();
    }

    /// closing the app must not leave ffplay singing on its own
    #[test]
    fn dropping_the_player_kills_its_process() {
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let mut p = Player::default();
        p.child = Some(child);
        p.started = Some(std::time::Instant::now());
        drop(p);
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "the player's process must not outlive the player"
        );
    }

    #[test]
    fn a_stream_player_is_installed() {
        let works = |bin: &str, arg: &str| {
            Command::new(bin)
                .arg(arg)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        assert!(
            works("pacat", "--version") || works("ffplay", "-version"),
            "neither pacat nor ffplay is installed: the keyboard would be silent"
        );
    }

    #[test]
    fn the_stream_reaches_a_real_player() {
        let mut cmd = glide_fallback_cmd();
        // no audio device in a test run: let SDL swallow the samples
        cmd.env("SDL_AUDIODRIVER", "dummy");
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("ffplay is not installed");
        let mut sink = child.stdin.take().unwrap();
        let mut s = SynthState::default();
        s.note_on(69);
        let mut raw = Vec::new();
        for _ in 0..24_000 {
            raw.extend_from_slice(&s.next_sample().to_le_bytes());
        }
        sink.write_all(&raw).unwrap();
        drop(sink);
        let st = child.wait().unwrap();
        assert!(st.success(), "ffplay rejected the stream: {st}");
    }

    #[test]
    fn synth_blip_has_the_requested_length_and_audible_level() {
        let p = std::env::temp_dir().join("neutron_synth_test.wav");
        write_synth_note(&p, 69, 0.3).unwrap();
        let s = read_wav_mono(&p, 48000).unwrap();
        assert!((s.len() as f64 / 48000.0 - 0.3).abs() < 0.02);
        let peak = s.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak > 0.02 && peak <= 1.0, "peak {peak}");
        let _ = std::fs::remove_file(&p);
    }
}

pub struct Player {
    child: Option<Child>,
    pub path: Option<PathBuf>,
    pub duration: f64,
    /// song time (seconds) where the loaded file starts; 0 for a full mix
    pub base: f64,
    start_pos: f64,
    started: Option<std::time::Instant>,
}

impl Drop for Player {
    /// ffplay is a separate process: without this it keeps singing after the
    /// window is gone, which is exactly what closing the app must never do.
    fn drop(&mut self) {
        self.stop();
    }
}

impl Default for Player {
    fn default() -> Self {
        Player {
            child: None,
            path: None,
            duration: 0.0,
            base: 0.0,
            start_pos: 0.0,
            started: None,
        }
    }
}

impl Player {
    pub fn set_source(&mut self, path: PathBuf) {
        self.stop();
        self.duration = wav_duration(&path);
        self.path = Some(path);
        self.base = 0.0;
    }

    /// Load a short clip that represents `base` seconds into the song (live preview).
    pub fn set_clip(&mut self, path: PathBuf, base: f64) {
        self.stop();
        self.duration = wav_duration(&path);
        self.path = Some(path);
        self.base = base;
        self.start_pos = 0.0;
    }

    pub fn is_playing(&self) -> bool {
        self.child.is_some()
    }

    pub fn play_from(&mut self, song_pos: f64) {
        self.stop();
        let Some(path) = self.path.clone() else { return };
        // offset inside the file, and the song time that offset corresponds to
        let pos = (song_pos - self.base).clamp(0.0, self.duration.max(0.0));
        let mut cmd = Command::new("ffplay");
        cmd.args(["-nodisp", "-autoexit", "-loglevel", "quiet", "-ss"])
            .arg(format!("{pos:.3}"))
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(c) = cmd.spawn() {
            self.child = Some(c);
            self.start_pos = pos;
            self.started = Some(std::time::Instant::now());
        }
    }

    /// Play a freshly rendered preview clip from its beginning.
    pub fn play_clip(&mut self, path: PathBuf, base: f64) {
        self.set_clip(path, base);
        self.play_from(base);
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.started = None;
    }

    /// Forget the loaded sound entirely: Play must never reach for a file that
    /// belongs to a score which is no longer on screen.
    pub fn clear(&mut self) {
        self.stop();
        self.path = None;
        self.duration = 0.0;
        self.base = 0.0;
        self.start_pos = 0.0;
    }

    /// Current playback position in seconds, or None while stopped.
    pub fn position(&mut self) -> Option<f64> {
        if let (Some(t), Some(c)) = (self.started, self.child.as_mut()) {
            if let Ok(Some(_)) = c.try_wait() {
                self.child = None;
                self.started = None;
                return None;
            }
            let pos = self.start_pos + t.elapsed().as_secs_f64();
            if self.duration > 0.0 && pos >= self.duration {
                self.stop();
                return None;
            }
            return Some(self.base + pos);
        }
        None
    }
}

const GLIDE_RATE: u32 = 48_000;
/// 2.5 ms of audio per write: the key must sound on the first frame it is hit
const GLIDE_CHUNK: usize = GLIDE_RATE as usize / 400;
/// how far ahead of the clock the stream is kept, so the player never starves
const GLIDE_LOOKAHEAD: f64 = 0.012;
/// the stream is kept warm after the last key so the next press is instant,
/// then shut down to give the audio device back
const GLIDE_IDLE_SECS: f64 = 60.0;
/// a glissando over sixteen keys is already more than anyone can play
const MAX_VOICES: usize = 16;
const HARMONICS: usize = 5;
const ATTACK_STEP: f32 = 1.0 / (0.003 * GLIDE_RATE as f32);
/// the key that was just left rings on for ~150 ms, like a struck string
const RING_RELEASE: f32 = 0.9990;
/// letting the key go cuts it in ~60 ms
const CUT_RELEASE: f32 = 0.9976;

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Attack,
    Hold,
    Release,
}

/// One plucked note. Every voice starts at zero amplitude, so a new key can be
/// stacked on top of the one still ringing: that is what a SoundFont does, and
/// it is why switching keys never steps the waveform (no click, no "file
/// switch" noise).
struct Voice {
    phase: f64,
    step: f64,
    level: f32,
    rel: f32,
    stage: Stage,
    /// live level of each partial, and how fast it dies away
    hamp: [f32; HARMONICS],
    hdec: [f32; HARMONICS],
}

impl Voice {
    fn new(freq: f64) -> Self {
        let bright = (440.0 / freq).powf(0.3).clamp(0.5, 1.7);
        let base = [1.0f32, 0.45, 0.22, 0.10, 0.05];
        let mut hamp = [0.0; HARMONICS];
        let mut hdec = [0.0; HARMONICS];
        for k in 0..HARMONICS {
            hamp[k] = base[k];
            // the fundamental rings on; the upper partials die like a struck
            // string, which is where the plucked character comes from
            let tau = if k == 0 {
                4.0 * bright
            } else {
                0.30 * bright / (k as f64).powf(1.4)
            };
            hdec[k] = (-1.0 / (tau * GLIDE_RATE as f64)).exp() as f32;
        }
        Voice {
            phase: 0.0,
            step: std::f64::consts::TAU * freq / GLIDE_RATE as f64,
            level: 0.0,
            rel: CUT_RELEASE,
            stage: Stage::Attack,
            hamp,
            hdec,
        }
    }

    fn release(&mut self, rate: f32) {
        if self.stage != Stage::Release {
            self.stage = Stage::Release;
            self.rel = rate;
        }
    }

    fn dead(&self) -> bool {
        self.stage == Stage::Release && self.level < 0.0008
    }

    fn next_sample(&mut self) -> f32 {
        match self.stage {
            Stage::Attack => {
                self.level += ATTACK_STEP;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Hold;
                }
            }
            Stage::Hold => {}
            Stage::Release => self.level *= self.rel,
        }
        let mut v = 0.0f64;
        for k in 0..HARMONICS {
            v += (self.hamp[k] as f64) * (self.phase * (k + 1) as f64).sin();
            self.hamp[k] *= self.hdec[k];
        }
        self.phase = (self.phase + self.step) % std::f64::consts::TAU;
        (v * self.level as f64) as f32
    }
}

/// The instrument: a small polyphonic voice pool. Pressing a key adds a voice,
/// leaving it releases every voice so they ring out together instead of being
/// cut off.
#[derive(Default)]
struct SynthState {
    voices: Vec<Voice>,
    /// samples rendered since the last sound, so the stream can idle out
    silent: u64,
}

impl SynthState {
    fn note_on(&mut self, midi: i32) {
        for v in &mut self.voices {
            v.release(RING_RELEASE);
        }
        if self.voices.len() >= MAX_VOICES {
            if let Some((i, _)) = self
                .voices
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.level.total_cmp(&b.1.level))
            {
                self.voices.remove(i);
            }
        }
        let freq = 440.0 * 2f64.powf((midi.clamp(0, 127) as f64 - 69.0) / 12.0);
        self.voices.push(Voice::new(freq));
        self.silent = 0;
    }

    fn note_off(&mut self) {
        for v in &mut self.voices {
            v.release(CUT_RELEASE);
        }
    }

    fn next_sample(&mut self) -> f32 {
        let mut v = 0.0f32;
        for voice in self.voices.iter_mut() {
            v += voice.next_sample();
        }
        self.voices.retain(|v| !v.dead());
        if self.voices.is_empty() {
            self.silent += 1;
        } else {
            self.silent = 0;
        }
        (v * 0.16).clamp(-0.94, 0.94)
    }
}

/// The stream player. `pacat` is a native PulseAudio client, so it plays what it
/// is given with the buffer it is asked for (10 ms here). ffplay goes through SDL
/// and asks the server for 2048 samples — 43 ms of delay before the first key.
fn glide_cmd() -> Command {
    let mut cmd = Command::new("pacat");
    cmd.args([
        "--playback",
        "--format=float32le",
        "--rate=48000",
        "--channels=1",
        "--latency-msec=15",
        "--process-time-msec=5",
        "--client-name=neutron",
        "--stream-name=keyboard",
    ]);
    cmd
}

/// Used when `pacat` is not installed: late, but at least audible.
fn glide_fallback_cmd() -> Command {
    let mut cmd = Command::new("ffplay");
    cmd.args([
        "-nodisp",
        "-autoexit",
        "-loglevel",
        "error",
        "-f",
        "f32le",
        "-ar",
        "48000",
        "-ch_layout",
        "mono",
        "-i",
        "pipe:0",
    ]);
    cmd
}

/// Start a player with its complaints going to the glide log.
fn spawn_stream(mut cmd: Command) -> Option<Child> {
    let log = std::env::temp_dir().join("neutron-glide.log");
    match std::fs::File::create(&log) {
        Ok(f) => cmd.stderr(Stdio::from(f)),
        Err(_) => cmd.stderr(Stdio::null()),
    };
    cmd.stdin(Stdio::piped()).stdout(Stdio::null());
    cmd.spawn().ok()
}

/// The keyboard strip's instrument, played through one long-lived player.
///
/// Spawning a player per key made the glissando stutter and click on every
/// switch. Here a single ffplay reads a raw PCM stream that the UI feeds note
/// presses into, so the keys sound like one instrument with overlapping notes.
#[derive(Default)]
pub struct Glide {
    child: Option<Child>,
    state: Arc<Mutex<SynthState>>,
    done: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Glide {
    /// Sound a key. Returns false when no stream could be started, so the
    /// caller can fall back to a one-shot blip.
    pub fn note_on(&mut self, midi: i32) -> bool {
        if !self.running() {
            self.start();
        }
        if !self.running() {
            return false;
        }
        match self.state.lock() {
            Ok(mut s) => {
                s.note_on(midi);
                true
            }
            Err(_) => false,
        }
    }

    /// Let go: the voices fade out instead of being clipped.
    pub fn note_off(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.note_off();
        }
    }

    /// The worker is the authority here: a dead worker with a still-running
    /// child used to look alive, which left the keyboard silent for good.
    fn running(&self) -> bool {
        // a panicked worker never sets `done`, so it has to be asked directly:
        // a dead feeder with a live child looks exactly like a working stream
        self.child.is_some()
            && !self.done.load(Ordering::Relaxed)
            && self
                .worker
                .as_ref()
                .map(|w| !w.is_finished())
                .unwrap_or(false)
    }

    /// Open the stream before the first key, so the first press is not late.
    pub fn warm(&mut self) {
        if !self.running() {
            self.start();
        }
    }

    fn start(&mut self) {
        self.stop();
        // the player's complaints go to a log instead of the void: a silent
        // keyboard has to be diagnosable
        let Some(mut child) =
            spawn_stream(glide_cmd()).or_else(|| spawn_stream(glide_fallback_cmd()))
        else {
            return;
        };
        let Some(mut sink) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return;
        };

        let state = Arc::new(Mutex::new(SynthState::default()));
        let done = Arc::new(AtomicBool::new(false));
        let (st, dn) = (state.clone(), done.clone());
        let worker = std::thread::spawn(move || {
            let mut buf = [0f32; GLIDE_CHUNK];
            let mut raw = [0u8; GLIDE_CHUNK * 4];
            let mut sent = 0u64;
            let idle = (GLIDE_IDLE_SECS * GLIDE_RATE as f64) as u64;
            let started = std::time::Instant::now();
            loop {
                if dn.load(Ordering::Relaxed) {
                    break;
                }
                let mut quiet = false;
                if let Ok(mut s) = st.lock() {
                    for v in buf.iter_mut() {
                        *v = s.next_sample();
                    }
                    quiet = s.silent > idle;
                }
                for (i, v) in buf.iter().enumerate() {
                    raw[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
                if sink.write_all(&raw).is_err() {
                    break;
                }
                sent += GLIDE_CHUNK as u64;
                // the first milliseconds are ahead of the clock, so this is
                // negative at the start: from_secs_f64 panics on that, which
                // used to kill this thread and leave the keyboard silent
                let ahead = sent as f64 / GLIDE_RATE as f64 - GLIDE_LOOKAHEAD;
                let now = started.elapsed().as_secs_f64();
                if ahead > now {
                    std::thread::sleep(std::time::Duration::from_secs_f64(ahead - now));
                }
                if quiet {
                    break;
                }
            }
            dn.store(true, Ordering::Relaxed);
        });

        self.state = state;
        self.done = done;
        self.child = Some(child);
        self.worker = Some(worker);
    }

    pub fn stop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Glide {
    fn drop(&mut self) {
        self.stop();
    }
}
