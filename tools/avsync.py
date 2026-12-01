#!/usr/bin/env python3
"""A/V offset of a recording, measured from the file itself (rift-recorder.html#build, job C of phase 2).

Finds visual onsets (sudden brightness jumps in a region of the picture) and audio onsets (sudden level rises in one
audio track) and pairs each visual onset with the nearest audio onset within --window ms.
offset = audio onset - video onset: negative = audio early, positive = audio late.

  tools/avsync.py FILE.mp4 [--track N] [--roi W:H:X:Y] [--window 300]

Real game: stand still with the camera locked on the champion and press Flash (or another bright, loud spell) a few
times, several seconds apart; ROI = a box around the champion (default: 400x400 at the picture centre).
Test window (testsrc --click): the whole picture flashes, so any ROI works. Pure Python + ffmpeg/ffprobe on PATH.
"""
import argparse
import array
import statistics
import subprocess
import sys


def video_luma(path, roi):
    """[(t, mean luma)] for every frame of the ROI, from ffmpeg signalstats."""
    w, h, x, y = roi.split(":")
    vf = f"crop={w}:{h}:{x}:{y},signalstats,metadata=print:key=lavfi.signalstats.YAVG:file=-"
    out = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", vf, "-f", "null", "-"],
                         capture_output=True, text=True, check=True).stdout
    res, t = [], None
    for line in out.splitlines():
        if line.startswith("frame:"):
            t = float(line.split("pts_time:")[1].split()[0])
        elif "YAVG=" in line and t is not None:
            res.append((t, float(line.split("=")[1])))
    return res


def audio_rms(path, track, ms=1):
    """[(t, rms)] in `ms` windows of audio track `track` (mono, 48 kHz)."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", f"0:a:{track}", "-ac", "1", "-ar", "48000",
                          "-f", "s16le", "-"], capture_output=True, check=True).stdout
    a = array.array("h")
    a.frombytes(raw[: len(raw) // 2 * 2])
    n = 48 * ms
    res = []
    for i in range(0, len(a) - n, n):
        s = sum(v * v for v in a[i:i + n]) / n
        res.append((i / 48000.0, s ** 0.5))
    return res


def onsets(series, rel, floor, min_gap, look):
    """Times where the value rises above max(floor, rel x the median of the previous `look` samples)."""
    out, last = [], -1e9
    vals = [v for _, v in series]
    for i in range(look, len(series)):
        t, v = series[i]
        base = statistics.median(vals[i - look:i])
        if v > max(floor, base * rel) and v - base > floor and t - last >= min_gap:
            out.append(t)
            last = t
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("file")
    ap.add_argument("--track", type=int, default=0, help="audio track index (0 Mix, 1 Game, 2 Spotify, 3 Discord)")
    ap.add_argument("--roi", default="400:400:(iw-400)/2:(ih-400)/2")
    ap.add_argument("--window", type=float, default=300, help="max |offset| in ms when pairing")
    ap.add_argument("--vjump", type=float, default=12, help="luma rise (0-255) that counts as a visual onset")
    ap.add_argument("--arel", type=float, default=6, help="audio level rise factor over the recent median")
    a = ap.parse_args()

    luma = video_luma(a.file, a.roi)
    # Visual: luma rises by vjump over the previous frame's level (flash bursts are one-frame steps).
    v_on, last = [], -1e9
    for (t0, y0), (t1, y1) in zip(luma, luma[1:]):
        if y1 - y0 >= a.vjump and t1 - last >= 1.0:
            v_on.append(t1)
            last = t1
    rms = audio_rms(a.file, a.track)
    a_on = onsets(rms, a.arel, 300.0, 1.0, 50)
    print(f"{len(luma)} frames, {len(v_on)} visual onsets; {len(rms)} ms of audio, {len(a_on)} audio onsets")
    pairs = []
    for tv in v_on:
        near = min(a_on, key=lambda ta: abs(ta - tv), default=None)
        if near is not None and abs(near - tv) * 1000 <= a.window:
            pairs.append((tv, (near - tv) * 1000))
    for tv, off in pairs:
        print(f"  video {tv:9.3f} s  offset {off:+7.1f} ms")
    if not pairs:
        print("no pairs found (check --roi, --track, --vjump)")
        sys.exit(1)
    offs = [o for _, o in pairs]
    fd = 1000 * statistics.median([b[0] - a[0] for a, b in zip(luma, luma[1:])]) if len(luma) > 1 else 0
    print(f"pairs {len(offs)}  median {statistics.median(offs):+.1f} ms  min {min(offs):+.1f}  max {max(offs):+.1f}"
          f"  (frame = {fd:.1f} ms: a visual onset is only known to +-1 frame)")


if __name__ == "__main__":
    main()
