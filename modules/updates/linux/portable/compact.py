"""Build the private libavcodec and libxml2 overrides for both Linux installers."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

SOURCES = {
    "https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz":
        "1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433",
    "https://download.gnome.org/sources/libxml2/2.15/libxml2-2.15.4.tar.xz":
        "98087fd181d9070724f3fbc65c7377db03038eb92bd882374daff44940138821",
    "https://codeload.github.com/KhronosGroup/Vulkan-Headers/tar.gz/refs/tags/v1.4.341":
        "8876aad926b2e72bdefddc34885472d5332e2d20aa3ed57313466f0bc982cf3f",
}
CODECS = ("h264", "hevc", "av1")


def unpack(url, directory, cache):
    name = url.rsplit("/", 1)[1]
    path = cache / name if cache else None
    if not path or not path.is_file():
        path = directory / name
        subprocess.run(["curl", "-fsSL", "--retry", "2", "--proto", "=https", "-o", path, url], check=True)
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != SOURCES[url]:
            raise ValueError(f"Wrong digest for {name}")
    subprocess.run(["bsdtar", "-xf", path, "-C", directory, "--no-same-owner"], check=True)


def flags(product):
    options = [
        "--prefix=/usr", "--disable-debug", "--disable-static", "--enable-shared",
        "--disable-doc", "--disable-programs", "--disable-avdevice", "--disable-avformat",
        "--disable-avfilter", "--disable-network", "--disable-everything", "--disable-autodetect",
        "--enable-xlib", "--enable-opencl", "--enable-zlib", "--enable-v4l2-m2m",
        "--enable-decoder=h264_v4l2m2m,hevc_v4l2m2m", "--enable-gpl", "--enable-version3",
        "--enable-libdrm", "--enable-libdav1d", "--enable-vaapi", "--enable-vdpau",
        "--enable-vulkan", "--enable-libvpl", "--enable-ffnvcodec", "--enable-nvdec",
        "--enable-cuvid", "--enable-amf", "--enable-pthreads", "--enable-x86asm",
        "--enable-decoder=h264,hevc,av1,libdav1d",
    ]
    options.extend(f"--enable-decoder={c}_{d}" for c in CODECS for d in ("cuvid", "qsv", "amf"))
    options.append("--enable-parser=h264,hevc,av1")
    options.extend(f"--enable-hwaccel={c}_{d}" for c in CODECS
                   for d in ("vaapi", "nvdec", "nvdec_cuarray", "vulkan", "vdpau"))
    if product == "Amaterasu":
        options.extend(["--enable-nvenc", "--enable-libx264", "--enable-libx265", "--enable-libsvtav1",
                        "--enable-encoder=libx264,libx264rgb,libx265,libsvtav1,h264_v4l2m2m,hevc_v4l2m2m"])
        options.extend(f"--enable-encoder={c}_{e}" for c in CODECS
                       for e in ("nvenc", "amf", "qsv", "vaapi", "vulkan"))
    return options


def build(work, output, jobs):
    xml = work / "libxml2-2.15.4"
    subprocess.run(["./configure", "--prefix=/usr", "--without-python", "--without-icu",
                    "--with-iconv", "--disable-static"], cwd=xml, check=True)
    subprocess.run(["make", f"-j{jobs}"], cwd=xml, check=True)
    # Pin headers that still expose VK_KHR_portability_subset for FFmpeg 9.1.
    headers = [str(work / "Vulkan-Headers-1.4.341/include")]
    if os.environ.get("CPATH"):
        headers.append(os.environ["CPATH"])
    env = dict(os.environ, CPATH=os.pathsep.join(headers))
    for product in ("Tsuki", "Amaterasu"):
        root = work / product
        root.mkdir()
        subprocess.run([work / "ffmpeg-9.1/configure", *flags(product)], cwd=root, env=env, check=True)
        config = (root / "config_components.h").read_text() + (root / "config.h").read_text()
        for option in flags(product):
            if option.startswith(("--enable-encoder=", "--enable-decoder=", "--enable-hwaccel=")):
                kind, names = option[9:].split("=")
                for name in names.split(","):
                    if f"#define CONFIG_{name.upper()}_{kind.upper()} 1\n" not in config:
                        raise RuntimeError(f"{product} missing {name} {kind}")
        subprocess.run(["make", f"-j{jobs}"], cwd=root, env=env, check=True)
        subprocess.run(["make", "install-libs", f"DESTDIR={root}/out"], cwd=root, env=env, check=True)
        dest = output / product
        dest.mkdir()
        for source in (root / "out/usr/lib/libavcodec.so.63", xml / ".libs/libxml2.so.16"):
            target = dest / source.name
            shutil.copyfile(source, target)
            subprocess.run(["strip", "--strip-unneeded", target], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for --compact-libs")
    parser.add_argument("--cache", type=Path, help="optional source archives named by URL basename")
    parser.add_argument("-j", type=int, default=6)
    args = parser.parse_args()
    args.output.mkdir()
    with tempfile.TemporaryDirectory(dir=args.output) as folder:
        work = Path(folder).resolve()
        with ThreadPoolExecutor(max_workers=3) as pool:
            list(pool.map(lambda url: unpack(url, work, args.cache), SOURCES))
        build(work, args.output.resolve(), args.j)
