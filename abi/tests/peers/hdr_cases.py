"""Shared HDR control flow on the private CPU model from tests/hdr/prepare.sh."""
import os
from pathlib import Path
from unittest.mock import patch


def run(Scenario):
    root = Path("runtime").resolve()
    assert (root / "libcuda.so.1").samefile("fixture.so")
    assert (root / "nvvfx/libs/libVideoFX.so").samefile("fixture.so")
    output = Path("hdr-output")
    output.write_bytes(bytes(1024))

    s = Scenario("hdr")
    settings = dict(enabled=True, sdr_brightness=0, contrast=0, saturation=0,
                    middle_gray=50, peak_brightness=1000)
    size = dict(width=16, height=16)
    frame = dict(frame="work", settings=settings)
    s.call("runtime_root", result=str(root))

    def approve(method, tuning=settings):
        s.peer("hdr.authorize", dict(size, operation=method, settings=tuning), True)

    for packed in (False, True):
        method = "open_with_packed_buffers" if packed else "open_in_current_context"
        start = dict(size, context="gpu", settings=settings)
        if packed:
            start.update(input="sdr", output="pq")
        approve(method)
        s.call(method, start, {"Ok": dict(packed=packed, staging=None)})
        s.call("uses_packed_buffers", result=packed)
        image = dict(size, pitch=64 if packed else 72)
        for operation, event in (("process", "output"), ("process_with_output", "consume"),
                                 ("enqueue_with_release", "release")):
            approve(operation)
            s.peer("hdr.produce", image, True)
            s.peer("hdr." + event, image, True)
            s.call(operation, frame, {"Ok": dict(pending=event == "release")})
        s.error("process", frame, 2, b"Confirm CUDA completion with is_idle before submitting")
        approve("is_idle", None)
        s.call("is_idle", result=True)
        approve("retire", None)
        s.call("retire", result={"Ok": None})
        s.error("is_idle", code=2, diagnostic=b"No active CUDA effect")

    # Limit dynamic loader substitution to this one child. No GPU driver or
    # host profile is used, even when the machine has a CUDA installation.
    with patch.dict(os.environ, VIBESHINE_TRUEHDR_RUNTIME=str(root), CUDA_VISIBLE_DEVICES="",
                    LD_LIBRARY_PATH=str(root) + os.pathsep + os.environ["LD_LIBRARY_PATH"]):
        s.run(subset=True, resources=True)
    assert output.read_bytes() == b"\xcb" + bytes(1023)
