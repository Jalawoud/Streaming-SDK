"""Exercise the same independent QML helper in the Linux display worker and linked launcher."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

SCENE = """
import QtQuick
import Fixture.Policy 1.0
Window {
    required property var cliRequest
    required property var launcherPreferences
    required property var launcherUpdates
    property bool sessionOwnsInput: false
    property bool gamepadConnected: false
    width: 760; height: 480
    visible: true
    PolicyCheck { id: policy }
    function smokeShelf() {
        const result = policy.review(75, "fit")
        return result.args.includes("--mode=1280x720x75")
            && result.args.includes("--pad=1,1,0,1")
            && result.args.includes("--vrr=1,4ms,9950,120,500,1")
            && result.args.includes("--stats")
            && result.labels.join("|") === "choice.mode = fit|launch.mode = fit|query.mode = fit"
            && result.reply.body === "6162" && result.reply.private === undefined
            && policy.review(5, "fit").args === undefined
            && policy.review(75, "wrong/path").labels === undefined
    }
}
"""


def test(root, backend, launcher, helper):
    target = root / launcher.name
    shutil.copy2(backend, root / backend.name)
    shutil.copy2(launcher, target)
    package = root / "core-plugins"
    package.mkdir()
    owner = "core.launcher-ui.fixture.policy"
    binding = dict(id=owner, name="Independent review", contract="launcher-ui/1", version="1.0.0",
                   privileges=dict(level="user", required=[], optional=[]))
    (package / "launcher-ui.json").write_text(json.dumps(binding))
    module = root / "Fixture/Policy"
    module.mkdir(parents=True)
    (module / "qmldir").write_text("module Fixture.Policy\nplugin fixture-policy\n")
    image = module / "libfixture-policy.so"
    shutil.copy2(helper, image)
    (root / "Main.qml").write_text(SCENE)
    (root / "scene.qrc").write_text('<RCC><qresource prefix="/"><file>Main.qml</file></qresource></RCC>')
    rcc = Path(subprocess.check_output(["qmake6", "-query", "QT_INSTALL_LIBEXECS"], text=True).strip())
    scene = package / (owner + ".rcc")
    subprocess.run([rcc / "rcc", "--binary", root / "scene.qrc", "-o", scene], check=True)
    for role, file in (("helper", image), ("scene", scene), ("launcher", target),
                       ("backend", root / backend.name)):
        print(role, hashlib.sha256(file.read_bytes()).hexdigest(), flush=True)

    def run(mode, expect):
        profile = root / mode
        profile.mkdir(exist_ok=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("STREAMING_")}
        env.update(HOME=str(profile), XDG_CONFIG_HOME=str(profile / "cfg"),
                   XDG_DATA_HOME=str(profile / "data"), XDG_CACHE_HOME=str(profile / "cache"),
                   QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software",
                   QT_FORCE_STDERR_LOGGING="1", QML_DISABLE_DISK_CACHE="1")
        flag = "--smoke-test" if mode == "worker" else "--smoke-test-native"
        result = subprocess.run([target, flag], env=env, cwd=root, timeout=25,
                                capture_output=True, text=True)
        print(result.stderr, flush=True)
        marker = "PASS independent " + mode
        if expect:
            assert result.returncode == 0 and marker in result.stderr
            if mode == "worker":
                assert "isolated external " + owner in result.stderr
                assert "PASS independent linked" not in result.stderr
        else:
            assert result.returncode == 1 and "PASS independent" not in result.stderr

    run("worker", True)
    run("linked", True)
    image.rename(module / "unselected.so")
    run("worker", False)
    print("PASS independent helper in both modes and missing helper refused without fallback")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("backend", "launcher", "helper"):
        parser.add_argument(name, type=Path)
    if not __debug__:
        parser.error("Python assertions are required")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory), args.backend, args.launcher, args.helper)
