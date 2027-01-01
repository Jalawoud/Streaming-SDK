"""Exercise the signed Mac library route, including denied and stale activations.
Run with the client binary and runtime --lib test executable as positional inputs.
"""
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

assert sys.platform == "darwin" and __debug__
sdk = Path(__file__).resolve().parents[2]
tools = runpy.run_path(str(sdk / "runtime/tools/package-apple-media.py"))
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    player = Path(shutil.copy2(Path(sys.argv[1]).resolve(), root))
    test = Path(sys.argv[2]).resolve()
    (root / "portable.dat").touch()
    plugins = root / "core-plugins"
    plugins.mkdir()
    env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp,
               SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy", SDL_JOYSTICK_HIDAPI="0",
               STREAMING_APPLE_FIXTURES=str(plugins))
    for name in ("STREAMING_MODULES", "STREAMING_CORE_SANDBOX"):
        env.pop(name, None)
    worker = root / "worker"
    tools["build"](worker)
    owner = "core.audio-output.pcm"
    media = plugins / (owner + ".media")
    library = root / (owner + ".dylib")
    binding = plugins / "audio-output.json"
    binding.write_text(json.dumps(dict(id=owner, name="Disposable PCM", version="1.0.0",
                                       contract="audio-output/1")))
    # Abrupt exit for one sentinel sample only. Never touch an audio device.
    source = (sdk / "runtime/native/tests/isolated_pcm.c").read_text()
    source = "#include <stdlib.h>\n" + source.replace(
        "if (memcmp(bytes,", "if (bytes[0] == 1) _Exit(23);\n    if (memcmp(bytes,")
    assert "_Exit(23)" in source
    (root / "sink.c").write_text(source)
    def build(src, dst):
        subprocess.run(["cc", "-std=c11", "-dynamiclib", "-I",sdk / "client/include", src,
                        "-o", dst], check=True)
    build(root / "sink.c", library)
    def check(diag, override=env):
        result = subprocess.run([player, "plugins", "check-media"], env=override, cwd=root,
                                timeout=16, capture_output=True, text=True)
        assert result.returncode and diag.casefold() in result.stderr.casefold(), result
        print("DENY", result.stderr.strip().splitlines()[-1])
    refused = subprocess.run([player, "plugins", "check-workers"], cwd=root, env=env,
                             capture_output=True, text=True, timeout=8)
    assert refused.returncode and "unavailable" in refused.stderr, refused
    print("DENY check-workers", refused.stderr.strip().splitlines()[-1])
    raw = Path(shutil.copy2(library, plugins))
    check("requires a sealed Apple")
    raw.unlink()
    for args, diag in ((dict(identity="local.streaming.media.core.audio-output.other"), "identity"),
                       (dict(grants={}), "sandbox"),
                       (dict(grants={"com.apple.security.app-sandbox": True,
                                     "com.apple.security.network.client": True}), "only App Sandbox")):
        tools["package"](worker,library,media,"-",**args)
        check(diag)
        media.unlink()
    tools["package"](worker, library, media, "-")
    check("require App Sandbox", dict(env, STREAMING_CORE_SANDBOX="off"))
    original = media.read_bytes()
    media.write_bytes(original + b"unexpected")
    check("trailing")
    media.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
    check("signature or identity rejected")
    media.write_bytes(original)
    legacy_id = "core.controller-source.legacy"
    source = (sdk / "runtime/native/tests/legacy_pad_provider.c").read_text()
    legacy = root / "legacy.c"
    legacy.write_text(source.replace("test.controller-source.legacy-telemetry", legacy_id) +
                      "\nSTREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1("
                      "const char *contract) { return strcmp(contract, api.contract) ? NULL : &api; }\n")
    legacy_image = plugins / (legacy_id + ".media")
    build(legacy, root / "legacy.dylib")
    tools["package"](worker, root / "legacy.dylib", legacy_image, "-")
    (plugins / "controller-source.json").write_text(json.dumps(dict(
        id=legacy_id, name="Legacy", version="1.0.0", contract="controller-source/1")))
    check("Apple workers require controller snapshots")
    legacy_image.unlink()
    repair = root / "plan.dylib"
    owner = "core.video-repair.callbacks"
    build(sdk / "runtime/native/tests/isolated_callbacks.c", repair)
    tools["package"](worker, repair, plugins / (owner + ".media"), "-")
    (plugins / "video-repair.json").write_text(json.dumps(dict(
        id=owner, name="Schedule", version="1.0.0", contract="video-repair/1",
        settings=[dict(key="enabled", kind="boolean", label="Enabled", default=True)])))
    mapper = root / "mapping.dylib"
    src = sdk / "client/examples/controllers"
    build(src / "assist.c", mapper)
    tools["package"](worker, mapper, plugins / "core.controller-source.assist.media", "-")
    shutil.copyfile(src / "controller-source.assist.json", plugins / "controller-source.json")
    subprocess.run([player, "plugins", "check-media"], cwd=root, env=env, timeout=20, check=True)
    result = subprocess.run([test, "--ignored", "--exact", "plugins::native::external::apple_tests::apple_media_lifetime",
                    "--test-threads=1", "--nocapture"], cwd=root, env=env, timeout=30,
                    stdout=subprocess.PIPE, text=True)
    print(result.stdout)
    assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout
