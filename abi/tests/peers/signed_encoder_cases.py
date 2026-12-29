"""Opt-in signed Linux workers. All packages, decisions and data are test-local."""
from base64 import b64decode
from hashlib import sha256
from itertools import groupby
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from encoder_cases import CATALOG, COMPLETE, OK, OUTPUT, PENDING, ROUTE, completion
from isolated_media_cases import HINTED, MARKED


ROOT = Path("signed-workers")
DOUBLE = dict(interface="example.math", major=1, operation="double")
ENCODER = dict(interface="streaming.worker", major=1, operation="encoder")
OBSERVE = dict(ENCODER, operation="observe")
PROCESS = dict(ENCODER, operation="process")
BLOCKED = b"worker is pending operator approval"
ISOLATION = dict(backend="bubblewrap", active=0)
PAIR = [DOUBLE["interface"], 1]
CALL = dict(interface=dict(id=PAIR[0], major=1, min_minor=0), operation="double", input=21)


def package(name):
    return dict(id="fixture." + name, executable=name, signature=name + ".sig",
                pinned_key="publisher.pem")


def signed(name):
    return dict(directory=str(ROOT.resolve()), package=package(name))


def privileges(name):
    required = {"encoder": [ENCODER], "observer": [OBSERVE], "processor": [PROCESS]}
    return dict(level="user", required=required.get(name, []),
                optional=[DOUBLE] if name == "consumer" else [])


def prepare(abi):
    """Sign the self-built fixtures once and discard the private publisher key."""
    sys.path.insert(0, str(abi / "bindings/python"))
    from streaming_sdk import SDK

    sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
    ROOT.mkdir(mode=0o700)
    with TemporaryDirectory(dir=ROOT) as tmp:
        key, message = Path(tmp, "private"), Path(tmp, "message")
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-out", ROOT / "publisher.pem"],
                       check=True)
        names = ["encoder", "provider", "layer", "consumer", "observer"]
        if os.environ.get("STREAMING_TEST_I915_NODE"):
            names.append("processor")
        for name in names:
            files = package(name)
            image = (Path("worker-" + name).read_bytes() if name in ("encoder", "processor") else
                     Path("worker-application").read_bytes() + name[0].encode())
            manifest = dict(version=2, drivers=[], privileges=privileges(name))
            with sdk.open("packages", dict(files=files)) as endpoint:
                artifact = endpoint.call("module.package", json.dumps(manifest).encode() + b"\n" + image)
                (ROOT / name).write_bytes(artifact)
                message.write_bytes(endpoint.call("module.signing_message", artifact))
            subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", message,
                            "-out", ROOT / files["signature"]], check=True)
    (ROOT / "playback.json").write_text(json.dumps(dict(package=package("encoder"))))
    (ROOT / "session.json").write_text('{"providers":[]}')


def metadata(name):
    return dict(artifact=sha256((ROOT / name).read_bytes()).hexdigest(), privileges=privileges(name))


def owner(name):
    # OpenSSL Ed25519 SPKI has a fixed header followed by the 32-byte key.
    public = b64decode((ROOT / "publisher.pem").read_text().splitlines()[1])
    return f"publisher:{sha256(public[-32:]).hexdigest()}:fixture.{name}"


def registration(name):
    return dict(signed=signed(name), interface=PAIR[0], major=1)


def decision(review, action):
    return dict(action=action, **{k: review[k] for k in ("owner", "artifact", "scope", "revision")})


def review_and_approve(Scenario, options, path):
    # The registration and one-shot APIs enqueue each exact deployment on
    # first use. Nothing in these signed images authorizes its own launch.
    s = Scenario("broker", dict(database=options["database"]))
    desc = dict(id=PAIR[0], major=1, minor=0, operations=["double"])
    s.call("builtin", dict(owner="base", descriptor=desc), None)
    s.error("layer.retryable", dict(registration("layer"), operations=["double"]), 2, BLOCKED)
    s.error("observer.start", signed("observer"), 2, BLOCKED)
    s.run(subset=True)

    reviews = {}

    def pending(raw):
        roles = {"standalone worker": "consumer", "interface consumer": "consumer",
                 "provider example.math v1": "provider", 'layer example.math v1 ["double"]': "layer",
                 "capture metadata observer": "observer", "playback video encoder": "encoder"}
        for item in json.loads(raw):
            role = item["scope"].split(" · ", 1)[0]
            name = roles[role]
            request = privileges(name)
            available = [DOUBLE] if role == "interface consumer" else request["required"]
            if (role in reviews or item["owner"] != owner(name)
                    or item["artifact"] != metadata(name)["artifact"] or item["request"] != request
                    or item["status"] != "pending" or item["revision"] != 1
                    or item["isolation"] != ISOLATION or item["approved"] or item["available"] != available):
                return False
            reviews[role] = item
        return reviews.keys() == roles.keys()

    preview = {}

    def playback_review(raw):
        preview.update(json.loads(raw))
        return preview["scope"].startswith("playback video encoder · ")

    s = Scenario("packages", options)
    s.call("encoder.review", path, playback_review)
    s.call("session.load", result=None)
    s.call("module.configured", result=metadata("provider"))
    s.error("session.register", PAIR, 2, BLOCKED)
    s.call("module.verify_files", result=metadata("consumer"))
    s.error("module.run", code=2, diagnostic=BLOCKED)
    s.error("session.run_consumer", code=2, diagnostic=BLOCKED)
    s.call("session.close", result=None)
    s.call("permissions.list", result=pending)
    s.run(subset=True)

    assert dict(preview, isolation=ISOLATION) == reviews["playback video encoder"]
    s = Scenario("packages", dict(database=options["database"]))
    for item in reviews.values():
        approve = decision(item, "approve")
        approve["optional"] = item["available"] if item["request"]["optional"] else []
        approved = dict(item, revision=2, status="approved", approved=item["available"])
        s.call("permissions.decide", approve, approved)
    s.error("permissions.decide", decision(preview, "deny"), 2, b"module state: Conflict")
    s.run(subset=True)
    return preview


def encoder(Scenario, database, path, playback):
    # Playback approval is specific to the reviewed role and revision.
    reason = "The signed provider could not launch with its approved resources"
    denied = {"Err": dict(kind="Unavailable", reason=reason, requirement=None, audit_id=None)}
    s = Scenario("broker", dict(database=database))
    s.call("encoder.bind", dict(signed=signed("encoder")), None)
    s.call("encoder.attempt", result=None)
    s.call("encoder.open", ROUTE, denied)
    s.call("encoder.end", result=None)
    s.call("encoder.close", result=None)
    s.call("encoder.from_config", dict(config=path, playback=True), "fixture.encoder")
    s.call("encoder.review", result=dict(playback, revision=2, status="approved", approved=[ENCODER]))
    s.call("encoder.attempt", result=None)
    s.call("encoder.enumerate", result=CATALOG)
    s.call("encoder.resource_reuse", ROUTE, "Independent")
    s.call("encoder.probe", ROUTE, OK)
    s.call("encoder.open", ROUTE, OK)
    s.call("encoder.control", "RequestKeyframe", completion("Applied"))
    s.call("encoder.submit", HINTED, completion(True))
    s.call("encoder.poll", result=PENDING)
    s.call("encoder.output_due", result={"Ok": True})
    s.call("encoder.readiness", result=True)
    s.call("encoder.poll", result=(OUTPUT, MARKED))
    s.call("encoder.output_due", result={"Ok": False})
    s.call("encoder.drain", result=COMPLETE)
    s.call("encoder.cleanup", result=None)
    s.call("encoder.end", result=None)
    s.call("encoder.close", result=None)
    s.run(subset=True)

    revoked = dict(playback, revision=3, status="revoked")
    s = Scenario("packages", dict(database=database, local_operator=True))
    s.call("permissions.decide_local", dict(decision(playback, "revoke"), revision=2),
           dict(revoked, isolation=ISOLATION))
    s.run(subset=True)
    s = Scenario("broker", dict(database=database))
    s.call("encoder.from_config", dict(config=path, playback=True), "fixture.encoder")
    s.call("encoder.review", result=revoked)
    s.call("encoder.attempt", result=None)
    s.call("encoder.open", ROUTE, denied)
    s.call("encoder.end", result=None)
    s.call("encoder.close", result=None)
    s.run(subset=True)


def application(Scenario, options):
    s = Scenario("packages", options)
    s.call("session.load", result=None)
    s.call("module.configured", result=metadata("provider"))
    s.call("session.register", PAIR, None)
    s.call("session.provider_owner", PAIR, owner("provider"))
    s.call("session.service.call", CALL, {"Ok": 42})
    s.call("module.verify_files", result=metadata("consumer"))
    s.call("module.run", result=None)
    s.call("session.run_consumer", result=None)
    s.call("session.close", result=None)
    s.call("module.session_scope", dict(clients=["fixture"]), None)
    s.run(subset=True)

    s = Scenario("broker", dict(database=options["database"], caller="stream", grants=[DOUBLE]))
    s.call("provider", registration("provider"), None)
    s.call("layer.retryable", dict(registration("layer"), operations=["double"]), None)
    s.call("owner", PAIR, owner("provider"))
    s.call("service.call", CALL, {"Ok": 44})
    s.call("consumer", dict(signed=signed("consumer"), grants=[DOUBLE]), None)

    # A call can be checked repeatedly. Each access check must retain the
    # original caller and its revision across both signed participants.
    def audit(raw):
        checks = [item for item, _ in groupby(json.loads(raw))]
        expected = []
        for caller, revision in (("builtin:stream", 0), (owner("consumer"), 2)):
            principal = dict(owner=caller, level="User", revision=revision, entry=None)
            expected.append(dict(stage="Immediate", effect=DOUBLE, delegated=False,
                                 decision="Granted", chain=[principal]))
        return checks == expected

    s.call("audit", result=audit)
    s.call("observer.start", signed("observer"), None)
    event = dict(attempt=9, source=dict(connector=7))
    s.call("observer.observe", dict(event, event=dict(stage="before")), None)
    after = dict(stage="after", result=dict(status="no_frame"))
    s.call("observer.observe", dict(event, event=after), None)
    s.call("observer.stop", result=None)
    s.run(subset=True)


def run(Scenario):
    if os.environ.get("STREAMING_WORKER_SCENARIO") != "1":
        return
    if os.geteuid() == 0:
        raise RuntimeError("Run signed worker qualification as an ordinary user")
    files = {k: v if k == "id" else str(ROOT.resolve() / v) for k, v in package("consumer").items()}
    session = dict(path=str(ROOT.resolve() / "session.json"), caller="stream",
                   grants=[DOUBLE], consumer_grants=[DOUBLE])
    with TemporaryDirectory(dir=Path.cwd()) as root:
        database = str(Path(root, "state.db"))
        options = dict(files=files, session=session, database=database, configured=signed("provider"))
        path = str(ROOT.resolve() / "playback.json")
        playback = review_and_approve(Scenario, options, path)
        encoder(Scenario, database, path, playback)
        application(Scenario, options)


if __name__ == "__main__":
    prepare(Path(sys.argv[1]).resolve())
