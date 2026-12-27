"""Exercise typed output callbacks using the same two C sinks in every binding."""
import json
from pathlib import Path


def native_outputs(Scenario):
    package = Path.cwd() / "outputs-package"
    state = Path.cwd() / "outputs-state"
    state.mkdir(exist_ok=True)
    config = dict(id="org.example.outputs", version="1.0.0", bundled_plugins=str(package))
    s = Scenario("native", dict(config, private_data=str(state)))
    for role in ("audio", "data"):
        audio = role == "audio"
        key = f"media.{role}."
        contract = f"{role}-output/1"
        s.peer("native.authorize", dict(config, contract=contract), True)
        layout = dict(channels=2, rate=48000) if audio else {}
        s.call("media.open", dict(layout, contract=contract), 1)
        s.call(key + "capabilities", result=dict(index=0, clock=audio, submit=True,
                                                legacy_audio=False, feedback=False))
        if audio:
            # The fixture has no legacy PCM callback. Only accepted frames
            # move the clock, whose sample time exceeds JavaScript precision.
            s.call("media.audio", b"\xfe\xff\x34\x12", True)
            s.call("media.audio", b"\x00\x00\x34\x12", False)
            now = 2**61 + 1
            s.call(key + "clock", now,
                   dict(position=1, time_us=now, rate=48000, discontinuity=7))
        for event, offset, chunk in (
            ("begin", 0, b""), ("chunk", 0, b"\0\xff"),
            ("chunk", 2, b"\x42\x80"), ("end", 0, b""),
        ):
            header = dict(encoding="test/fmt", event=event, frame_bytes=4,
                          speaker_mask=3 if audio else 0, offset=offset,
                          record_bytes=4 if event == "chunk" else 0)
            if event == "begin":
                header["descriptor"] = '{ "key" : 42 }'
            s.call(key + "submit", json.dumps(header).encode() + b"\n" + chunk, True)
        s.call("media.close", result=None)
    # Send only the final fragment. The provider validates both 64-bit
    # fields as well as the custom channel mask and sample rate.
    s.peer("native.authorize", dict(config, contract="audio-output/1"), True)
    s.call("media.open", dict(contract="audio-output/1", channels=12, rate=768000), 1)
    total = 2**36
    header = dict(encoding="test/multichannel", frame_bytes=64, speaker_mask=4095,
                  record_bytes=total, offset=total - 5)
    s.call("media.audio.submit", json.dumps(header).encode() + b"\nfinal", True)
    s.call("media.close", result=None)
    s.run(prefix=("media.audio", "media.data."))
