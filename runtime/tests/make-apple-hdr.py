"""Write a lossless moving Main 10 PQ fixture using FFmpeg with libx265."""
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile


def pq(nits):
    value = (nits / 10000) ** (2610 / 16384)
    return round(64 + 876 * ((3424 / 4096 + 2413 / 128 * value) /
                            (1 + 2392 / 128 * value)) ** (2523 / 32))


width, height = 1280, 720
levels = [0, 1, 10, 50, 100, 203, 400, 1000]
row = b"".join(struct.pack("<H", pq(v)) * (width // 8) for v in levels)
chroma = struct.pack("<H", 512) * (width * height // 2)
params = ("colorprim=9:transfer=16:colormatrix=9:pools=4:bframes=0:keyint=60:"
          "scenecut=0:aud=1:repeat-headers=1:hdr10=1:lossless=1:"
          "master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)"
          "L(10000000,1):max-cll=1000,400:log-level=error")
with tempfile.TemporaryDirectory() as tmp:
    video = Path(tmp) / "steps.hevc"
    cmd = ["ffmpeg", "-v", "error", "-f", "rawvideo", "-s", "1280x720", "-r", "60",
           "-pix_fmt", "yuv420p10le", "-i", "-", "-c:v", "libx265", "-preset", "ultrafast",
           "-color_range", "tv", "-color_primaries", "bt2020", "-color_trc", "smpte2084",
           "-colorspace", "bt2020nc", "-x265-params", params, "-f", "hevc", video]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE) as proc:
        for i in range(300):
            x = (i * 7) % (width - 120)
            stripe = (struct.pack("<H", 64) * x + struct.pack("<H", pq(1000)) * 120 +
                      struct.pack("<H", 64) * (width - x - 120))
            proc.stdin.write(row * (height - 100) + stripe * 100 + chroma)
        proc.stdin.close()
        if proc.wait():
            raise RuntimeError("HEVC fixture generation failed")
    data = video.read_bytes()
offsets = [m.start() for m in re.finditer(b"\x00\x00\x00?\x01\x46", data)] + [len(data)]
if len(offsets) != 301 or offsets[0]:
    raise RuntimeError("Expected 300 access-unit delimiters")
with Path(sys.argv[1]).open("xb") as out:
    for start, end in zip(offsets, offsets[1:]):
        out.write(struct.pack(">I", end - start) + data[start:end])
