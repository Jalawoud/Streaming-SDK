"""Run a disposable, noninteractive client backend with signed Apple App Sandbox workers."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import shutil
import subprocess
import sys
import tempfile

assert sys.platform == "darwin"
sdk = Path(__file__).resolve().parents[2]
src = sdk / "runtime/native/tests"
exe = Path(sys.argv[1]).resolve()

def cmd(*args):
    subprocess.run(args, check=True, cwd=root, timeout=35)

def manage(*args, error=None):
    result = subprocess.run([player, "plugins", "manage", *args], cwd=root,
                            capture_output=True, env=env, timeout=10)
    assert result.stdout, result.stderr
    answer = json.loads(result.stdout.splitlines()[-1])
    assert answer["ok"] == (error is None), answer
    if error:
        assert answer["code"] == error, answer
        print("DENY", error)

def worker(name, op, signed=True, wrong=False, exclusive=False):
    owner = "local.video-filter." + name
    identifier = "local.streaming.filter." + (owner if not wrong else owner+"-other")
    info = root / (name + ".plist")
    info.write_bytes(plistlib.dumps(dict(CFBundleIdentifier=identifier, CFBundleName=name,
                                         CFBundleVersion="1")))
    binary = root / (name + ".worker")
    cmd("cc", "-O2", "-DOP="+str(op), '-DOWNER="'+owner+'"', '-DSENTINEL="'+str(sentinel)+'"',
        "-Wl,-sectcreate,__TEXT,__info_plist,"+str(info), src / "apple_filter.c", "-o", binary)
    cmd("codesign", "--force", "--sign", "-", "--identifier", identifier,
        *(["--entitlements", ent] if signed else []), binary)
    cmd("codesign", "--verify", "--strict", binary)
    binding = root / (name+".json")
    desc = dict(id="core.video-filter."+name, name=name, version="1.0.0",
                contract="video-filter-worker/1")
    if exclusive:
        desc["claims"] = {"video-filter":"exclusive"}
    binding.write_text(json.dumps(desc))
    manage("install-native", binding, binary)
    return owner

def play(stages, *failures):
    result = subprocess.run([player, "video-fixture", clip, "--mode=256x256x60",
                             "--profile=h264", "--managed-plugins"], env=env, cwd=root,
                            capture_output=True, timeout=25, text=True)
    print(result.stderr[-1800:])
    assert result.returncode == 0 and "decoded 5, submitted 5" in result.stdout, result
    digest = hashlib.sha256()
    for y in range(16,21):
        value = y
        for s in stages:
            value = value+7 if s == 1 else value*2
        digest.update(bytes([value])+bytes([y])*65535+b'\x80'*32768)
    assert re.findall("SHA-256: ([0-9a-f]{64})", result.stdout)[-1] == digest.hexdigest(), result
    for diagnostic in failures:
        assert diagnostic in result.stderr, result.stderr
    assert result.stderr.count("signed App Sandbox media package") >= 2
    assert result.stderr.count("App Sandbox full-frame worker") >= len(stages)
    print("PASS", stages, failures, digest.hexdigest())

with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory(dir=Path.home()) as private:
    root = Path(tmp)
    sentinel = Path(private) / "sentinel"
    sentinel.write_text("synthetic denial control")
    ent = root / "private.plist"
    ent.write_bytes(plistlib.dumps({"com.apple.security.app-sandbox":True}))
    env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp,
               SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy", PRIVATE_MARKER="sentinel")
    for k in ("STREAMING_MODULES","STREAMING_CORE_SANDBOX"):
        env.pop(k,None)
    player = Path(shutil.copy2(exe,root))
    (root / "portable.dat").touch()
    plugins = root / "core-plugins"
    plugins.mkdir()
    tools = runpy.run_path(str(sdk / "runtime/tools/package-apple-media.py"))
    dispatcher = root / "dispatcher"
    tools["build"](dispatcher)
    for slot, suffix, source in (("video-decode","planar",src / "planar_provider.c"),
                                 ("video-render","pixels",sdk / "client/examples/render/pixels.c")):
        owner = "core."+slot+"."+suffix
        cmd("cc","-std=c11","-dynamiclib","-fPIC","-DSTREAMING_FIXTURE_HEADLESS",
            "-I",sdk / "client/include",source,"-o",root / (owner+".dylib"))
        tools["package"](dispatcher, root / (owner+".dylib"), plugins / (owner+".media"), "-")
        (plugins / (slot+".json")).write_text(json.dumps(dict(id=owner,name=slot,contract=slot+"/1")))
    clip = root / "units"
    clip.write_bytes(b"".join(bytes([0,0,0,5,0,0,1,101,y]) for y in range(16,21)))
    beta = worker("beta",2)
    alpha = worker("alpha",1)
    exclusive = worker("exclusive",1,exclusive=True)
    play([])
    manage("enable", beta)
    manage("enable", alpha)
    manage("enable", exclusive, error="exclusive_filter")
    play([1,2])
    for name,op,ok,wrong,diag in [("plain",1,False,False,"video.filter.open"),
                                 ("other",1,True,True,"video.filter.open"),
                                 ("broken",3,True,False,"video.filter.worker"),
                                 ("slow",4,True,False,"plugin timeout")]:
        item = worker(name,op,ok,wrong)
        manage("enable",item)
        play([1,2],diag)
        manage("disable",item)
    manage("disable",alpha)
    play([2])
