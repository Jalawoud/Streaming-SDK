"""Host-selected libraries and synthetic application providers, without a desktop."""
import base64
import json
import os
from pathlib import Path
import tempfile


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUB"
    "AScY42YAAAAASUVORK5CYII="
)
ART = dict(mime="Png", bytes=list(PNG))
COVER = dict(artwork=ART, provenance="UserOverride")


def _ok(value):
    return dict(result={"Ok": value}, decision={"disposition": "Fulfilled"})


def _controller(data):
    key = json.loads(data)["controller"]
    return len(key) == 32 and all(type(i) is int and 0 <= i <= 255 for i in key)


def _application(Scenario):
    contract = dict(provider="studio", feature="review", client="core.review",
                    namespace="review", version=2)
    s = Scenario("application", {"contract": contract})
    s.peer("launch.resolve", None, "../escape")
    s.call("resolve", {}, None)
    s.peer("launch.resolve", None, "mix")
    s.call("resolve", {}, "mix")
    s.call("path", dict(key="mix", resume=False), "review-v2/mix/launch")

    entry = dict(id="7", name="Mixer", kind="Tool", last_played=12, install_dir=None)
    catalog = _ok(dict(coverage="Complete", source_location=None, entries=[entry]))
    s.peer("library.discover", None, catalog)
    s.call("discover", {}, catalog)
    small = dict(id="7", max_bytes=3)
    s.peer("library.artwork", small, _ok(ART))
    s.error("artwork", small, 2, b"invalid provider completion")
    request = dict(id="7", max_bytes=len(PNG))
    s.peer("library.artwork", request, _ok(ART))
    s.call("artwork", request, _ok(ART))
    s.peer("library.artwork_with_provenance", request, _ok(COVER))
    s.call("artwork_with_provenance", request, _ok(COVER))

    app = dict(app_id=7)
    s.call("prepare_launch", app, _controller)
    s.error("launch", dict(app_id=8), 1, b"application changed after preparation")
    s.call("cancel_attempt", {}, True)
    s.call("is_cancelled", {}, True)
    s.error("launch", app, 2, b"application launch cancelled before provider entry")

    s.peer("application.launch", dict(app_id=7, cancelled=False), _ok(None))
    s.call("launch", app, _ok(None))
    if os.name == "nt":
        s.call("@share.windows_activity")
    else:
        s.error("@share.windows_activity", code=3, diagnostic=b"unsupported operation")
    explanation = dict(operation="application.running", warning="Application status unavailable",
                       reason="The query timed out", outcome="The host may retry",
                       action="FailOperation", audit_id=72)
    failure = dict(result={"Err": None}, decision=dict(
        disposition={"Changed": "FailOperation"}, explanation=explanation))
    s.peer("application.running", None, failure)
    s.call("running", {}, failure)
    s.peer("application.running", None, _ok(True))
    s.call("running", {}, _ok(True))
    s.peer("application.poll_exit", None, _ok("Success"))
    s.call("poll_exit", {}, _ok("Success"))
    s.peer("application.cleanup", None, None)
    s.call("cleanup", {}, None)
    s.call("cleanup", {}, None)

    # The next attempt should receive cleanup on release even without explicit cleanup.
    s.peer("application.launch", dict(app_id=7, cancelled=False), _ok(None))
    s.call("launch", app, _ok(None))
    s.peer("application.cancel_attempt", None, None)
    s.call("cancel_attempt", {}, True)
    s.peer("application.cleanup", None, None)
    s.run(subset=True)


def _apollo_schema(data):
    schema = json.loads(data)
    fields = {field["key"]: field for field in schema["fields"]}
    mode = fields["mode"]
    return (schema["title"] == "Apollo Backwards Compatibility"
            and mode["kind"] == "choice" and mode["default"] == "auto"
            and [option["value"] for option in mode["options"]] == ["auto", "enabled", "disabled"]
            and fields["enable_pairing"]["default"] is True
            and fields["pairing_permissions"]["default"] is False
            and fields["fallback_mode"]["default"] == "1920x1080x60")


def _libraries(Scenario, root):
    apps = root / "steamapps"
    install = apps / "common/Example"
    install.mkdir(parents=True)
    (apps / "libraryfolders.vdf").write_text(
        'libraryfolders { 0 { path ' + json.dumps(str(root)) + ' } }', encoding="utf-8")
    (apps / "appmanifest_42.acf").write_text(
        'AppState { appid "42" name "Example" installdir "Example" LastPlayed "123" }',
        encoding="utf-8")
    grid = root / "userdata/100/config/grid"
    grid.mkdir(parents=True)
    (grid / "42p.png").write_bytes(PNG)

    s = Scenario("libraries", {"steam": {"roots": [str(root)]}})
    s.error("steam.default_roots", code=3, diagnostic=b"unsupported operation")
    s.error("steam.scan", {"roots": []}, 1, b"Steam roots are fixed at open")
    game = dict(name="Example", kind="Game", last_played=123)
    row = dict(game, app_id=42, install_directory=str(install))
    s.call("steam.scan", result=dict(games=[row], complete=True, warning=None))
    entry = dict(game, id="42", install_dir=str(install))
    s.call("steam.discover", result=_ok(dict(
        coverage="Complete", source_location=str(root), entries=[entry])))
    s.call("steam.artwork", dict(id="43", max_bytes=len(PNG)), _ok(None))
    s.call("steam.artwork", dict(id="42", max_bytes=len(PNG)), _ok(COVER))
    s.call("apollo.schema", result=_apollo_schema)
    s.call("apollo.tile_png", 42, b"")
    asset = Path(__file__).resolve().parents[3] / "modules/host/apollo-compat/assets/input.png"
    s.call("apollo.tile_png", 0x7ffffffb, asset.read_bytes())
    s.run(subset=True)


def run(Scenario):
    _application(Scenario)
    with tempfile.TemporaryDirectory(dir=".") as root:
        _libraries(Scenario, Path(root).resolve())
