#!/usr/bin/env python3
"""Turn the PJS corpus (CC BY-SA 4.0) into an UTAU-style bank NEUTRON can use.

One unit per sung note: the consonant + vowel that the corpus alignment says
was sung on that note, cut from the song, named by its romaji mora.  The note's
own MIDI pitch is written to units.csv so a renderer can pitch-shift from the
real source frequency instead of guessing.

usage: pjs_bank.py <corpus_dir> <out_dir> [--max-takes N]
"""
import array, math, os, re, shutil, struct, subprocess, sys, tempfile, wave

VOWELS = {"a", "i", "u", "e", "o"}
CONS = {"k", "g", "s", "sh", "z", "j", "t", "ch", "ts", "d", "h", "b", "p", "n",
        "m", "y", "r", "w", "f", "ky", "ny", "ry", "gy", "hy", "my", "by", "py"}
SKIP = {"pau", "cl", "xx", "sil"}


def vlq(b, i):
    v = 0
    while True:
        c = b[i]; i += 1; v = (v << 7) | (c & 0x7F)
        if not c & 0x80:
            return v, i


def read_midi(path):
    """(us_per_quarter, [(on_tick, off_tick, key)]) for the busiest channel."""
    b = open(path, "rb").read()
    hlen = struct.unpack(">I", b[4:8])[0]
    _, ntr, div = struct.unpack(">HHH", b[8:14])
    i, tempo, tracks = 8 + hlen, 500000, []
    for _ in range(ntr):
        ln = struct.unpack(">I", b[i + 4:i + 8])[0]
        i += 8; end = i + ln; tick = 0; run = None; notes = []
        while i < end:
            d, i = vlq(b, i); tick += d
            st = b[i]
            if st < 0x80:
                st = run
            else:
                i += 1
            hi = st & 0xF0
            if hi in (0x80, 0x90):
                k, v = b[i], b[i + 1]; i += 2
                notes.append((tick, k, hi == 0x90 and v > 0))
            elif hi in (0xC0, 0xD0):
                i += 1
            elif hi == 0xFF:
                typ = b[i]; i += 1
                ln2, i = vlq(b, i)
                if typ == 0x51 and ln2 >= 3:
                    tempo = int.from_bytes(b[i:i + 3], "big")
                i += ln2
            else:
                i += 2
            run = st
        tracks.append(notes)
        i = end
    # pair note-on/note-off per channel-less stream; pick the track with most notes
    best = max(tracks, key=len) if tracks else []
    out, open_ = [], {}
    for tick, key, on in best:
        if on:
            open_.setdefault(key, []).append(tick)
        elif open_.get(key):
            out.append((open_[key].pop(0), tick, key))
    return tempo, div, sorted(out)


def read_lab(path):
    segs = []
    for line in open(path, encoding="utf-8", errors="replace"):
        p = line.split()
        if len(p) == 3:
            segs.append((int(p[0]) * 1e-7, int(p[1]) * 1e-7, p[2]))
    return segs


def flat(src, dst):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", src, "-ac", "1",
                    "-ar", "48000", "-c:a", "pcm_s16le", dst], check=True)


def est_f0(x, rate):
    """Median f0 of a sung unit: box-average, decimate to 8 kHz, autocorrelate."""
    D, sr = 6, rate // 6

    def frame(start):
        seg = x[start:start + int(0.045 * rate)]
        if len(seg) < int(0.045 * rate):
            return None
        acc, y = 0, []
        for i, v in enumerate(seg):
            acc += v
            if i >= D:
                acc -= seg[i - D]
            if i >= D - 1 and (i - (D - 1)) % D == 0:
                y.append(acc / D)
        n = len(y)
        lo, hi = int(sr / 600), min(int(sr / 70), n - 200)
        if hi <= lo:
            return None
        e0 = sum(v * v for v in y[:n - hi])
        if e0 <= 0:
            return None
        rs = []
        for lag in range(lo, hi):
            xy = 0.0
            for i in range(n - hi):
                xy += y[i] * y[i + lag]
            e = math.sqrt(e0 * sum(v * v for v in y[lag:lag + (n - hi)])) + 1e-9
            rs.append((lag, xy / e))
        m = max(r for _, r in rs)
        for lag, r in rs:                      # shortest strong period, not the
            if r >= 0.92 * m and r > 0.5:      # longest one: avoids subharmonics
                return sr / lag
        return None

    got = [f for f in (frame(int(len(x) * p)) for p in (0.15, 0.45, 0.75)) if f]
    if not got:
        return None
    got.sort()
    return got[len(got) // 2]


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    corpus, out = sys.argv[1], sys.argv[2]
    max_takes = 6
    if "--max-takes" in sys.argv:
        max_takes = int(sys.argv[sys.argv.index("--max-takes") + 1])

    wav_dir = out
    os.makedirs(wav_dir, exist_ok=True)
    rows, seen = [], {}
    tmp = tempfile.mkdtemp(prefix="pjs_")
    songs = sorted(d for d in os.listdir(corpus)
                   if d.startswith("pjs") and os.path.isdir(os.path.join(corpus, d)))
    for n, song in enumerate(songs):
        d = os.path.join(corpus, song)
        src = os.path.join(d, song + "_song.wav")
        mid = os.path.join(d, song + ".mid")
        lab = os.path.join(d, song + ".lab")
        if not (os.path.exists(src) and os.path.exists(mid) and os.path.exists(lab)):
            continue
        tempo, div, notes = read_midi(mid)
        # These MIDIs carry no tempo meta at all, so note ticks only line up with
        # the recording if we take the BPM from the song's own text file.
        meta_txt = os.path.join(d, song + ".txt")
        if os.path.exists(meta_txt):
            m = re.search(r"BPM:\s*([0-9.]+)",
                          open(meta_txt, encoding="utf-8", errors="replace").read())
            if m:
                tempo = int(60e6 / float(m.group(1)))
        segs = read_lab(lab)
        if not notes or not segs:
            continue
        f16 = os.path.join(tmp, "flat.wav")
        flat(src, f16)
        w = wave.open(f16, "rb")
        rate = w.getframerate()
        pcm = array.array("h", w.readframes(w.getnframes()))
        w.close()
        sec = lambda t: t * tempo / div / 1e6
        for t0, t1, key in notes:
            a, b = sec(t0), sec(t1)
            inside = [s for s in segs if s[2] not in SKIP and s[1] > a and s[0] < b]
            units = []
            for j, s in enumerate(inside):
                if s[2] not in VOWELS:
                    continue
                start, alias = s[0], s[2]
                jj = inside.index(s)
                if jj > 0:
                    p = inside[jj - 1]
                    if p[2] in CONS and 0.0 <= s[0] - p[1] <= 0.05:
                        start, alias = p[0], p[2] + s[2]
                units.append((start, s[1], alias))
            # ん is sung as a bare nasal with no vowel: give it its own unit
            # instead of dropping it, or the bank cannot say "n" at all.
            nasals = [(s[0], s[1], "n") for s in inside if s[2] == "N"]
            for u0, u1, alias in units + nasals:
                key_take = (alias, key)
                if seen.get(key_take, 0) >= max_takes:
                    continue
                lo = max(0, int((u0 - 0.01) * rate))
                hi = min(len(pcm), int((u1 + 0.03) * rate))
                if hi - lo < int(0.06 * rate):
                    continue
                seen[key_take] = seen.get(key_take, 0) + 1
                name = "%s_%04d" % (song, len(rows))
                # -6 dBFS headroom per unit: the songs peak at full scale, and a
                # bank whose units clip measures as clipped no matter the score.
                cut = pcm[lo:hi]
                peak = max((abs(v) for v in cut), default=0)
                if peak:
                    g = 0.5 * 32767.0 / peak
                    cut = array.array("h", [int(v * g) for v in cut])
                with wave.open(os.path.join(wav_dir, name + ".wav"), "wb") as o:
                    o.setnchannels(1); o.setsampwidth(2); o.setframerate(rate)
                    o.writeframes(cut.tobytes())
                # Measure the pitch it was actually sung at: these MIDIs carry
                # no tempo map and the takes have rubato, so tick maths drifts
                # against the recording. Keep the notated pitch as a fallback.
                notated = 440.0 * 2.0 ** ((key - 69) / 12.0)
                f0 = est_f0(cut, rate) or notated
                rows.append((name + ".wav", alias, "%.2f" % f0, key, song))
        if (n + 1) % 20 == 0:
            print("  %d/%d songs, %d units" % (n + 1, len(songs), len(rows)), flush=True)
    shutil.rmtree(tmp, ignore_errors=True)
    with open(os.path.join(out, "oto.ini"), "w", encoding="utf-8") as f:
        for name, alias, *_ in rows:
            f.write("%s=%s,0,0\n" % (name, alias))
    with open(os.path.join(out, "units.csv"), "w", encoding="utf-8") as f:
        f.write("file,alias,f0,key,src\n")
        for r in rows:
            f.write(",".join(str(x) for x in r) + "\n")
    print("units %d  aliases %d  -> %s" % (len(rows), len({r[1] for r in rows}), out))


if __name__ == "__main__":
    main()
