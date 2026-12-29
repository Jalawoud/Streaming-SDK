"""Exercise both installed applications with the same two freshly built libraries.

This is a qualification fixture. It creates the review and all packages itself.
Use --prepare to generate an example without approving anything. With --app
the fixture runs only its own packages. Never approve a plugin-supplied review.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

SOURCE = Path(__file__).resolve().parents[1] / "groups" / "adapter"
METHODS = {
    "meter": ["sample", "double", "read", "remember", "recall"],
    "panel": ["show", "forward", "status", "next", "read", "recall"],
}
TOPIC = "example.status"


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def pin(path):
    return {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def write(path, document):
    path.write_text(json.dumps(document, indent=2), encoding="utf-8")
    return path


def grant(interface, operation):
    return {"interface": interface, "major": 1, "operation": operation}


PUBLISH = grant("streaming.events", "publish." + TOPIC)
READ = grant("streaming.events", "read." + TOPIC)
DOUBLE = grant("example.meter", "double")


def build(root, cc, name):
    library = root / (name + (".dll" if os.name == "nt" else ".so"))
    source = SOURCE / "examples" / (name + ".c")
    include = str(SOURCE / "include")
    if Path(cc).name.lower() in {"cl", "cl.exe"}:
        args = ["/nologo", "/std:c11", "/LD", "/MT", "/D_CRT_SECURE_NO_WARNINGS",
                "/I", include, str(source), "/Fe:" + str(library)]
    else:
        flags = ["-static-libgcc"] if os.name == "nt" else ["-fPIC", "-fvisibility=hidden"]
        args = ["-std=c11", "-shared", *flags, "-I", include, str(source), "-o", str(library)]
    subprocess.run([cc, *args], cwd=root, check=True, timeout=90)
    return pin(library)


def package(root, name, image):
    meter = name == "meter"
    interface = "example." + name
    minor = int(meter)
    manifest = {
        "kind": "library",
        "plugin": {
            "source": "https://github.com/example/" + name,
            "version": "1.0.0",
            "provides": {interface: f"1.{minor}.0"},
            "optionalDependencies": {} if meter else {"https://github.com/example/meter": "^1"},
        },
        "descriptor": {"id": interface, "major": 1, "minor": minor, "operations": METHODS[name]},
        "request": {"optional": [PUBLISH, READ, DOUBLE]},
    }
    return {"id": name, "revision": 1, "manifest": pin(write(root / (name + ".json"), manifest)),
            "image": image, "entries": METHODS[name], "approved": []}


def call(name, method, value=None, minor=0):
    return {"op": "call", "interface": "example." + name, "major": 1, "min_minor": minor,
            "method": method, "input": value, "timeout_ms": 5000}


def review_for(adapter, packages):
    meter, panel = packages
    return {
        "version": 1, "name": "qualified", "adapter": adapter,
        "installations": [dict(meter, approved=[PUBLISH]), dict(panel, approved=[READ, DOUBLE])],
        "topics": [{"name": TOPIC, "schema": "integer", "capacity": 2, "active": None}],
    }


def exercise(apps, root, adapter, packages, *, system_path=False):
    review_file = root / "review.json"
    profile = root / "profile"
    profile.mkdir()
    # Windows shell folder discovery derives LocalAppData from the profile.
    # A nonexistent folder stops the OS worker before image staging.
    if os.name == "nt":
        for folder in ("Local", "Roaming"):
            (profile / "AppData" / folder).mkdir(parents=True)
    env = os.environ.copy()
    for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
                "APPDATA", "LOCALAPPDATA", "USERPROFILE"):
        env[key] = str(profile)
    if os.name == "nt":
        env.update(APPDATA=str(profile / "AppData/Roaming"), LOCALAPPDATA=str(profile / "AppData/Local"))

    if system_path:
        # Keep the build toolchain available to the fixture compiler only.
        env["PATH"] = (os.pathsep.join([str(Path(os.environ["SystemRoot"]) / "System32"), os.environ["SystemRoot"]])
                       if os.name == "nt" else os.defpath)
        for key in ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
            env.pop(key, None)
        print("Launching applications with only system directories on PATH")

    def invoke(exe, receipt=None, commands=(), expect_error=False):
        args = (["inspect", str(review_file)] if receipt is None else
                ["run", str(review_file), receipt])
        data = "".join(json.dumps(c) + "\n" for c in commands)
        p = subprocess.run([exe, "plugins", "peers-v1", *args], encoding="utf-8", cwd=root,
                           capture_output=True, input=data, env=env, timeout=60)
        if expect_error:
            check(p.returncode != 0 and '"ready":true' not in p.stdout,
                  f"{exe} accepted an unapproved deployment")
            return
        check(p.returncode == 0, f"{exe} failed with {p.returncode}\n{p.stderr[-2000:]}")
        return [json.loads(line) for line in p.stdout.splitlines() if line.strip()]

    meter, panel = packages
    separate = review_for(adapter, packages)["installations"]
    shared = [dict(x, approved=[PUBLISH, READ, DOUBLE]) for x in packages]
    for mode, installs in [("meter", [meter]), ("panel", [panel]), ("ungranted", packages),
                           ("separate", separate), ("shared", shared)]:
        review = review_for(adapter, packages)
        review["installations"] = installs
        if mode == "shared":
            review["share_memory_data_and_failure"] = [["meter", "panel"]]
        write(review_file, review)
        if mode == "meter":
            checks = [(call("meter", "double", 21), 42), (call("meter", "double", 21, 2), ...),
                      (call("meter", "double", 999), ...), (call("meter", "sample", 30), 30)]
        elif mode in ("panel", "ungranted"):
            checks = [(call("panel", "show", 21), 21), (call("panel", "status"), None)]
        else:
            checks = [(call("panel", "show", 21), 42), (call("panel", "status"), None),
                      *((call("meter", "sample", n), n) for n in [17, 18, 19]),
                      (call("panel", "status"), 19), (call("panel", "next"), 18),
                      (call("panel", "next"), 19), (call("panel", "next"), None),
                      ({"op": "revoke", "id": "meter"}, True), (call("meter", "read"), ...),
                      (call("panel", "show", 21), ... if mode == "shared" else 21)]
        previous = None
        for app_id, exe in apps.items():
            info, = invoke(exe)
            count = 1 if mode == "shared" else len(installs)
            check(info["application"] == app_id and len(info["processes"]) == count and
                  info["adapter"] == adapter and info["topics"] == review["topics"],
                  f"incorrect review summary {info}")
            check([member["image"] for unit in info["processes"] for member in unit["members"]]
                  == [item["image"] for item in installs], "unreviewed image")
            if previous:
                invoke(exe, previous, expect_error=True)
            previous = info["receipt"]
            output = invoke(exe, previous, [cmd for cmd, _ in checks] + [{"op": "close"}])
            check(output[0] == {"ready": True} and len(output) == len(checks) + 1, output)
            for (cmd, expected), actual in zip(checks, output[1:]):
                if expected is ...:
                    check("error" in actual, (cmd, actual))
                    if cmd.get("input") == 999:
                        check("decision" in actual, "lost failed provider decision")
                elif cmd["op"] == "revoke":
                    check(actual == {"revoked": True}, actual)
                else:
                    check("decision" in actual and actual["value"] == expected, (cmd, actual))
            print(f"PASS {app_id} {mode} processes={count} commands={len(checks)}")
    # Unequal grants cannot be repaired by declaring a shared process.
    review["installations"] = separate
    write(review_file, review)
    for exe in apps.values():
        invoke(exe, expect_error=True)
    print("PASS unequal authority rejected before launch")


def prepare(root, args):
    adapter = pin(shutil.copyfile(args.adapter, root / args.adapter.name))
    packages = [package(root, name, build(root, args.cc, name)) for name in METHODS]
    print("SHA-256", json.dumps({p["id"]: p["image"]["sha256"] for p in packages},
                                sort_keys=True), "adapter", adapter["sha256"])
    return adapter, packages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--app", action="append", metavar="ID=EXECUTABLE")
    mode.add_argument("--prepare", type=Path, metavar="NEW_DIRECTORY")
    parser.add_argument("--adapter", required=True, type=Path)
    parser.add_argument("--cc", default="gcc" if os.name == "nt" else "cc")
    parser.add_argument("--system-path", action="store_true",
                        help="launch tested applications without build-time runtime search paths")
    args = parser.parse_args()
    if args.prepare is not None:
        args.prepare.mkdir(mode=0o700)
        root = args.prepare.resolve(strict=True)
        print(write(root / "review.json", review_for(*prepare(root, args))))
        return
    apps = {k: Path(v).resolve(strict=True) for k, v in (s.split("=", 1) for s in args.app)}
    check(len(args.app) == len(apps), "duplicate application ID")
    with tempfile.TemporaryDirectory(prefix="sdk-group-") as tmp:
        root = Path(tmp).resolve()
        exercise(apps, root, *prepare(root, args), system_path=args.system_path)


if __name__ == "__main__":
    main()
