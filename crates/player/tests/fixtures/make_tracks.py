"""Writes the multi-track fixture for tests/player.rs: two tracks of two files each.

Frame g of the timeline (g / 30 s) shows g in binary: 8 stripes 40 px wide, stripe j white when
bit j is set, so a test can read from the screen which frame each tile shows.
  cam_a: g 0..59 in cam_a-0.mp4 (0 s), 60..119 in cam_a-1.mp4 (2 s)
  cam_b: starts 0.1 s late: g 3..62 in cam_b-0.mp4 (0.1 s), 63..119 in cam_b-1.mp4 (2.1 s)

Needs ffmpeg with libx265: python3 make_tracks.py [ffmpeg]
"""

import pathlib
import subprocess
import sys

FFMPEG = sys.argv[1] if len(sys.argv) > 1 else "ffmpeg"
OUT = pathlib.Path(__file__).parent / "tracks"
TRACKS = {"cam_a": [(0, 60), (60, 120)], "cam_b": [(3, 63), (63, 120)]}


def encode(path: pathlib.Path, first: int, count: int) -> None:
    stripes = f"if(mod(floor((N+{first})/pow(2,floor(X/40))),2),235,16)"
    subprocess.run(
        [
            FFMPEG, "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "color=c=black:s=320x240:r=30",
            "-vf", f"geq=lum='{stripes}':cb=128:cr=128",
            "-frames:v", str(count),
            "-c:v", "libx265", "-crf", "18", "-x265-params", "keyint=15:min-keyint=15:bframes=0:log-level=error",
            "-pix_fmt", "yuv420p", "-color_range", "tv", "-colorspace", "smpte170m",
            "-tag:v", "hvc1", "-movflags", "+faststart", str(path),
        ],
        check=True,
    )


OUT.mkdir(parents=True, exist_ok=True)
for name, files in TRACKS.items():
    for number, (first, end) in enumerate(files):
        path = OUT / f"{name}-{number}.mp4"
        encode(path, first, end - first)
        print(path, end - first, "frames")
