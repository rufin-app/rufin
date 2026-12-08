#!/usr/bin/env python3
"""Records what Rufin plays to the loopback sound card (snd-aloop) and compares it with a file.

loopback-capture.py FILE [--seconds 3] [--sub N]

Run it while a scripts/check.py run plays FILE with bit-perfect on for the Loopback output, unmuted
(a run starts muted at zero volume). It reads what the card was opened
with, records that many seconds from the card's other side, decodes FILE to the same format and
says where in the file the recording begins and whether every frame after that is the file's.
"""
import argparse, pathlib, subprocess, sys, tempfile, time

FORMATS = {"S16_LE": ("S16LE", 2), "S24_3LE": ("S24LE", 3), "S24_LE": ("S24_32LE", 4), "S32_LE": ("S32LE", 4),
           "FLOAT_LE": ("F32LE", 4)}


def playing(sub):
    """The (substream, parameters) Rufin has open and running, waiting a few seconds for it."""
    end = time.time() + 5
    while True:
        found = [path for path in sorted(pathlib.Path("/proc/asound/Loopback/pcm0p").glob("sub*"))
                 if "RUNNING" in (path / "status").read_text() and (sub is None or path.name == f"sub{sub}")]
        if len(found) == 1:
            params = dict(line.split(": ", 1) for line in (found[0] / "hw_params").read_text().splitlines())
            return int(found[0].name[3:]), params
        if found:
            sys.exit("several substreams play: " + ", ".join(path.name for path in found) + "; pick one with --sub")
        if time.time() > end:
            sys.exit("nothing plays to the loopback card: is bit-perfect on for it, and the track playing?")
        time.sleep(0.1)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("file")
    parser.add_argument("--seconds", type=int, default=3)
    parser.add_argument("--sub", type=int)
    args = parser.parse_args()
    sub, params = playing(args.sub)
    alsa, rate, channels = params["format"], params["rate"].split()[0], int(params["channels"])
    print(f"the card is open at {alsa} {rate} Hz, {channels} channels")
    if alsa not in FORMATS:
        sys.exit(f"no comparison for {alsa} yet")
    gst, width = FORMATS[alsa]
    frame = width * channels
    with tempfile.TemporaryDirectory() as folder:
        recorded, decoded = pathlib.Path(folder, "recorded"), pathlib.Path(folder, "decoded")
        subprocess.run(["arecord", "-q", "-D", f"hw:Loopback,1,{sub}", "-f", alsa, "-r", rate, "-c", str(channels),
                        "-t", "raw", "-d", str(args.seconds), str(recorded)], check=True)
        subprocess.run(["gst-launch-1.0", "-q", "filesrc", f"location={args.file}", "!", "decodebin", "!",
                        "audioconvert", "dithering=none", "!", f"audio/x-raw,format={gst},channels={channels}", "!",
                        "filesink", f"location={decoded}"], check=True)
        capture, file = recorded.read_bytes(), decoded.read_bytes()
    if not any(capture):
        sys.exit("the recording is silent: unmute the run and set its volume to 1")
    # A stretch from the middle of the recording finds where in the file it sits.
    middle = len(capture) // frame // 2 * frame
    at = file.find(capture[middle:middle + 400 * frame])
    while at >= 0 and at % frame:
        at = file.find(capture[middle:middle + 400 * frame], at + 1)
    if at < 0:
        sys.exit("the recording is not the file's audio: what arrived was changed, or another track played")
    start = at - middle
    first = max(0, -start)
    length = min(len(capture) - first, len(file) - start - first)
    same = capture[first:first + length] == file[start + first:start + first + length]
    print(f"{length // frame} frames compared, from file frame {(start + first) // frame}"
          + (f" ({first // frame} recorded frames before the file begins left out)" if first else ""))
    if not same:
        differing = sum(capture[first + offset:first + offset + frame] != file[start + first + offset:start + first + offset + frame]
                        for offset in range(0, length, frame))
        sys.exit(f"NOT identical: {differing} frames differ")
    print("identical to the file, bit for bit")


main()
