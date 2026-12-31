"""Offline package, database, operator and provider tests for each consumer."""
from hashlib import sha256
import json
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from broker_cases import pending, processor_fixture


# Public signatures from src/packages/tests.rs, for inert data only.
IMAGE = b"example bytes"
DIGEST = sha256(IMAGE).hexdigest()
PUBLISHER = "93a9515e96683122e5a8652962e866056fcf0a508067f817fbb7317df41b5578"
SIGNATURE = bytes.fromhex(
    "aa3e19399277fda6c9e353f683eb3a3be47acfb25d250869db5863be6ff5676e"
    "95606cc6421b09c4b2b6eae6a9d2a06a1f429a0dffb16cccbc40e6ca72cec10e"
)
KEY = """-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAGW9Hmv4TPLxc2/NdKkbLEzjilRmpkOPthrqX0Hpw3Uc=
-----END PUBLIC KEY-----
"""


def _packages(Scenario, root, *, private_only=False):
    (root / "publisher.pem").write_text(KEY)
    (root / "worker").write_bytes(IMAGE)
    (root / "worker.sig").write_bytes(SIGNATURE)
    files = dict(id="example", executable="worker", signature="worker.sig",
                 pinned_key="publisher.pem")
    paths = {k: str(root / v) if k != "id" else v for k, v in files.items()}
    manifest = b'{"version":1,"drivers":[]}'
    (root / "worker.json").write_bytes(manifest + b"\r\n")
    normalized = b'{"version":1,"drivers":[],"reuse":"independent"}'
    package = (IMAGE + normalized + len(normalized).to_bytes(4, "little")
               + b"\x1fVIBESHINE-WORKER-MANIFEST\x1e")
    read = dict(path=paths["executable"], limit=len(IMAGE))
    decision = dict(owner=f"publisher:{PUBLISHER}:example", artifact=DIGEST,
                    scope="standalone", revision=1, action="approve")
    s = Scenario("packages", dict(files=paths))
    s.call("module.package", manifest + b"\n" + IMAGE, package)
    s.call("module.package_files", str(root / "worker.json"), package)
    s.call("module.read_artifact", result=IMAGE)
    s.call("module.signing_message", IMAGE,
           b"vibeshine.native-state-worker.v1\nexample\n" + bytes.fromhex(DIGEST))
    s.error("file.read", read, 3)
    s.error("permissions.decide_local", decision, 3)
    s.error("permissions.approve_root", decision, 3)
    s.error("module.run_protected", code=3)
    s.error("protected.serve_core", 1000, 3)
    s.error("protected.serve_module", dict(uid=1000, id="example", pinned_key=paths["pinned_key"]), 3)
    s.run(subset=True)

    configured = dict(directory=str(root), package=files)
    s = Scenario("packages", dict(files=paths, configured=configured, local_operator=True))
    metadata = dict(artifact=DIGEST, privileges=None)
    s.call("file.read", read, IMAGE)
    s.call("module.inspect_files", result=dict(artifact=DIGEST, owner=decision["owner"],
                                             manifest=None, requires_approval=False))
    s.call("module.verify_files", result=metadata)
    s.error("module.verify", SIGNATURE + IMAGE + b"!", 2)
    s.error("module.metadata", diagnostic=b"verify a module first")
    s.call("module.verify", SIGNATURE + IMAGE, metadata)
    s.call("module.metadata", result=metadata)
    s.call("permissions.validate", decision, None)
    s.call("database.open", str(root / "host.db"), None)
    s.error("database.open", str(root / "other.db"), 3)
    if not private_only:
        s.call("database.prepare_secret_migration", result=None)
    s.call("module.configured", result=metadata)
    # This fixture has an authentic v1 signature but no v2 privilege declaration.
    if os.name == "nt":
        s.error("module.review", False, 2,
                b"Windows isolated workers require a signed v2 or v3 declaration")
    else:
        s.call("module.review", False, None)
    dependency = dict(id="linux.vibeshine-drm", requirement="optional")
    claims = [dict(module="example", publisher=PUBLISHER, dependency=dependency)]
    s.call("module.drivers", [dependency], None)
    if not private_only:
        s.call("module.prepare_launch", result=True)
    s.call("database.record_driver_dependencies", [dependency], None)
    s.error("database.remove_module_data", "0" * 64, diagnostic=b"unexpected artifact digest")
    s.call("database.driver_dependencies", result=claims)
    s.call("database.remove_module_data", DIGEST, None)
    s.call("database.driver_dependencies", result=[])
    # This image has no request to approve. Neither decision path may create one.
    for method in ("permissions.decide", "permissions.decide_local"):
        s.error(method, decision, 2, b"module state: Conflict")
    s.call("permissions.list", result=[])
    s.error("module.session_scope", {"clients": ["example"]}, 2,
            b"a session scope requires a signed User v2 worker")
    s.call("update.configured", result=None)
    s.run(subset=True)
    assert not (root / "other.db").exists()
    if sys.platform in ("linux", "win32"):
        _assignments(Scenario, root / "assigned")


def _assignments(Scenario, root):
    """Review a signed image without activating it or authorizing use."""
    package = processor_fixture(root)["package"]
    layout = dict(width=2, height=1, format="Bgra8")

    def binding(resource, role="process"):
        path = root / f"{resource}-{role}.json"
        config = dict(resource=resource, assignment={role: layout})
        path.write_text(json.dumps(dict(package=package, config=config)))
        return str(path)

    artifact = sha256((root / package["executable"]).read_bytes()).hexdigest()
    resources = ("seat.one", "seat.two")

    def pending_only(raw):
        reviews = json.loads(raw)
        return (len(reviews) == len(resources) and
                all(r["artifact"] == artifact and r["status"] == "pending" and
                    r["revision"] == 1 and not r["approved"] for r in reviews) and
                all(any(r["scope"].startswith(f"isolated v1 Process · {res} · ")
                        for r in reviews) for res in resources))

    s = Scenario("packages", dict(database=str(root / "review.db")))
    for resource in resources:
        scope = f"isolated v1 Process · {resource} · " + json.dumps(layout, separators=(",", ":"))
        s.call("assigned.review", binding(resource), pending("process", scope))
    s.error("assigned.review", binding("seat.one", "admin_observe"), 2,
            b"incorrect isolated provider authority")
    # The rejected role must not create another deployment or change either revision.
    s.call("permissions.list", result=pending_only)
    s.run(subset=True)


def _database(Scenario, root):
    config = dict(database=str(root / "host.db"), builtin=dict(
        id="demo", tables=["scores"], statements={
            "create": "CREATE TABLE scores (id INTEGER PRIMARY KEY, score INTEGER)",
            "insert": "INSERT INTO scores VALUES (?1, ?2)",
            "read": "SELECT id, score FROM scores ORDER BY id",
        }))
    s = Scenario("packages", config)
    init = "database.initialize_builtin"
    create = dict(op="sql", name="create")
    insert = dict(op="sql", name="insert", params=[1, 42])
    put = dict(op="put", key="version", value=[1])
    query = dict(steps=[dict(op="sql", name="read")])
    s.call(init, dict(steps=[create, insert, put]), [{"changes": 0}, {"changes": 1}, None])
    # A uniqueness conflict must roll back both the SQL and the record changes.
    s.error(init, dict(steps=[dict(put, value=[2]), dict(insert, params=[2, 7]), insert]), 2,
            lambda msg: b"UNIQUE" in msg)
    s.call("database.store.get", "version", [1])
    s.call("database.store.list", "ver", ["version"])
    s.call("database.read_builtin", query, [[[1, 42]]])
    s.peer("database.read_builtin", [[[1, 42]]], {"winner": 1})
    s.call("database.read_builtin", dict(query, callback=True), {"winner": 1})
    s.call("database.store.apply", dict(checks=[dict(key="version", expected=[1])],
           changes=[{"Delete": {"key": "version"}}]), None)
    s.call("database.store.get", "version", None)
    s.run(subset=True)
    s = Scenario("packages", config)
    s.call("database.read_builtin", query, [[[1, 42]]])
    s.run(subset=True)


def _updates(Scenario, root):
    # The release proof is bound to the exact OS and architecture.
    if os.name != "nt" and os.uname().machine != "x86_64":
        return
    bundle = root / "bundle.json"
    target, publisher, pin = "example/linux-x86_64", PUBLISHER, "publisher.pem"
    release = dict(version="1.0.1", sha256=DIGEST, proof=(
        "fa74dfb45015fce13a74ea4dd4dec97418b16a9b549badded5c7af6e1421e536"
        "83498d27d128cf41a9822392a691aa356a6edc4eea6d8245e15f9d44959b0500"))
    if os.name == "nt":
        target, pin = "example/windows-x86_64", "release.pem"
        publisher = "fdf993cfd6748fe475d9c5de4f3e5b1e8b99273c113befc9a6f492c9d749ea9b"
        (root / pin).write_text("""-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAL0WDfTBMVkqodXnyy7RKG5DnczF8ZC85hk2wxOTpYRg=
-----END PUBLIC KEY-----
""")
        release["proof"] = (
            "efd68e1f4d3e00cfa98c8da6b5eb4ea420ed0e6d541b1828ee5f3c99e2136ce4"
            "bbec375fdbcb727204951df05903b789221048b7d7c300aa8ffb9303a703fb0f")
    bundle.write_text(json.dumps(dict(pinned_key=pin, updates=dict(
        version="1.0.0", repository="example/tool", directory="data"))))
    verified = dict(version="1.0.1", filename=DIGEST + ".bin",
                    release=dict(release, worker_signature=None))
    installed = root / "data" / f"example-{publisher}" / (DIGEST + (".exe" if os.name == "nt" else ""))
    s = Scenario("packages", dict(bundle=dict(id="example", config=str(bundle))))
    s.call("update.bundle", result=dict(id="example", target=target,
           limit=268435456, repository="example/tool", settings_id=None))
    s.call("update.verified_version", result="1.0.0")
    s.call("update.verify_release", release, verified)
    s.call("update.newer", result=True)
    s.error("update.stage", b"wrong image", 2)
    s.call("update.downloaded", result=None)
    s.call("update.verify_release", release, verified)
    s.call("update.stage", IMAGE, None)
    s.call("update.downloaded", result=verified)
    s.call("update.review_download", result=None)
    s.call("update.install", result=None)
    s.call("update.installed_bundle", result=str(installed))
    s.call("update.verified_version", result="1.0.1")
    s.run(subset=True)
    assert installed.read_bytes() == IMAGE


def _sessions(Scenario, root):
    path = root / "session.json"
    pair = ["example.math", 1]
    spec = dict(id=pair[0], major=1, min_minor=0)
    desc = dict(id=pair[0], major=1, minor=0, operations=["inc", "skip"])
    inc = dict(interface=pair[0], major=1, operation="inc")
    graph = dict(providers=[dict(builtin="demo", interface=pair[0], major=1)],
                 hooks=[dict(name="compute", timeout_ms=3000, participants=[dict(inc, min_minor=0)])],
                 topics=[dict(name="score", capacity=1)])
    if os.name != "nt" and os.geteuid() == 0:
        graph["worker_account"] = dict(uid=65534, gid=65534)
    path.write_text(json.dumps(graph))
    visible = dict(desc, operations=["inc"])
    builtins = {"catalog": ["list"], "events": ["read.score", "publish.score"], "hooks": ["compute"]}
    catalog = [visible] + [dict(id="streaming." + name, major=1, minor=0,
               client_crate="streaming-host-sdk", operations=ops) for name, ops in builtins.items()]
    grants = [dict(interface=d["id"], major=1, operation=op)
              for d in catalog for op in d["operations"]]
    session = dict(path=str(path), caller="hostapp", grants=grants,
                   builtins=[dict(name="demo", init=True, descriptor=desc)])
    s = Scenario("packages", dict(session=session))
    s.call("session.packages", result=[])
    s.call("session.review", result=[])
    s.call("session.release_lock", result={})
    s.peer("demo.worker.run", desc, None)
    s.call("session.load", result=None)
    s.call("session.provider_owner", pair, "builtin:demo")
    service = "session.service."
    op = dict(interface=spec, operation="inc", input=41)
    s.call(service + "catalog.list", None, {"Ok": catalog[:3]})
    s.call(service + "catalog.discover", 4, [{"Ok": d} for d in catalog])
    s.call(service + "resolve", spec, {"Ok": visible})
    s.call(service + "available", op, {"Ok": True})
    denied = {"Err": "Denied"}
    s.call(service + "call", dict(op, operation="skip"), denied)
    # Immediate permission does not permit keeping or replaying a deferred request.
    raw = dict(op, input="41")
    for suffix, data in [("", op), ("_raw", raw)]:
        s.call(service + "defer" + suffix, data, denied)
        s.call(service + "run_deferred" + suffix, dict(data, id=[0] * 16), denied)
    caller = "builtin:hostapp"
    result = {"Ok": 42}
    report = dict(result=result, decision={"disposition": "Fulfilled"})
    hook = dict(name="compute", input=41)
    hooked = {"Ok": [dict(inc, reply={"Ok": report})]}
    s.call(service + "hook.available", hook, {"Ok": True})
    for method, request, reply in [
        ("call", op, result), ("call_reported", op, {"Ok": report}),
        ("invoke_raw", raw, {"Ok": "42"}),
        ("invoke_reported_raw", raw, {"Ok": dict(report, result={"Ok": "42"})}),
        ("hook.broadcast", hook, hooked), ("hook.chain", hook, hooked),
    ]:
        s.peer("demo.provider.call", dict(caller=caller, input=41, operation="inc"), report)
        s.call(service + method, request, reply)
    topic = dict(name="score")
    event = dict(sequence=2, publisher=caller, payload=42)
    for seq, value in enumerate([12, 42], 1):
        s.call(service + "topic.publish", dict(topic, input=value), {"Ok": seq})
    s.call(service + "topic.latest", topic, {"Ok": event})
    s.call(service + "topic.next", topic, dict(after=2, result={"Ok": dict(event=event, missed=1)}))
    s.call("session.audit", result=[])
    s.call("session.close", result=None)
    s.error("session.provider_owner", pair, diagnostic=b"load the session graph first")
    s.run(subset=True)

    # A one-shot graph requires a persistent database and no built-in callback.
    path.write_text(json.dumps(dict(graph, hooks=[], providers=[])))
    s = Scenario("packages", dict(session=dict(path=str(path)), database=str(root / "host.db")))
    s.call("session.run", result=None)
    s.run(subset=True)


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as directory:
        root = Path(directory)
        _packages(Scenario, root)
        _database(Scenario, root)
        _updates(Scenario, root)
        _sessions(Scenario, root)
