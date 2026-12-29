"""Integration through real signed providers and consumers, with no relay."""
from base64 import b64decode
from contextlib import contextmanager
from hashlib import sha256
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import time

from owner_context import operation
from graph import CALLER, ENTRY, GRANTS, MATH, TOPIC, owner_calls
from encoder_case import ENCODER, signed_encoder
from session_cases import STREAM
from signed_encoder_cases import BLOCKED, OBSERVE, decision, package
from transport import check, denied, encode

ROLES = dict(provider=[], consumer=GRANTS, observer=[OBSERVE], encoder=[ENCODER])
ISOLATION = dict(backend="appcontainer" if os.name == "nt" else "bubblewrap", active=0)


@contextmanager
def workspace():
    # The SDK closes endpoints synchronously, but an isolated worker can
    # retire in the background and briefly retain the last SQLite reference.
    # Windows denies unlink until the reader releases it. Retry only that
    # sharing violation on our own directory, and fail any persistent leak.
    temp = TemporaryDirectory()
    try:
        yield Path(temp.name).resolve()
    finally:
        deadline = time.monotonic() + 5
        while True:
            try:
                temp.cleanup()
                break
            except PermissionError as error:
                if getattr(error, "winerror", None) != 32 or time.monotonic() >= deadline:
                    raise
                time.sleep(.05)


def prepare(sdk, image, directory, roles):
    identities = {}
    with TemporaryDirectory(dir=directory) as private:
        key, message = Path(private, "test.key"), Path(private, "preimage")
        pin = directory / "publisher.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-out", pin], check=True)
        public = b64decode(pin.read_text().splitlines()[1])
        publisher = sha256(public[-32:]).hexdigest()
        for role, grants in ROLES.items():
            if role not in roles:
                continue
            binding = package(role)
            declaration = dict(level="user", required=[] if role == "consumer" else grants,
                               optional=grants if role == "consumer" else [])
            manifest = dict(version=2, drivers=[], privileges=declaration)
            with sdk.open("packages", dict(files=binding)) as signer:
                body = encode(manifest) + b"\n" + image.read_bytes()
                package_bytes = signer.call("module.package", body)
                (directory / role).write_bytes(package_bytes)
                message.write_bytes(signer.call("module.signing_message", package_bytes))
            subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", message,
                            "-out", directory / binding["signature"]], check=True)
            identities[role] = dict(owner=f"publisher:{publisher}:fixture.{role}",
                                    artifact=sha256(package_bytes).hexdigest())
    return identities


def authorize(sdk, directory, identities, database, path, playback):
    with sdk.open("broker", dict(database=database)) as owner:
        for role, operation in (("consumer", "consumer"), ("observer", "observer.start")):
            if role not in identities:
                continue
            signed = dict(directory=str(directory), package=package(role))
            body = dict(signed=signed, grants=GRANTS) if role == "consumer" else signed
            denied(owner, operation, body, BLOCKED.decode())
    approvals = {}
    options = dict(database=database)
    if "provider" in identities:
        options["session"] = dict(path=str(path))
    with sdk.open("packages", options) as review:
        if "provider" in identities:
            preview, = check(review, "session.review")
            assert preview["owner"] == identities["provider"]["owner"]
        if "encoder" in identities:
            preview = review.call_json("encoder.review", str(playback))
            assert preview["owner"] == identities["encoder"]["owner"]
        pending = check(review, "permissions.list")
        assert len(pending) == len(identities)
        for item in pending:
            role = item["owner"].rsplit(".", 1)[1]
            assert role in identities and role not in approvals
            assert all(item[key] == value for key, value in identities[role].items())
            assert item["status"] == "pending" and item["revision"] == 1 and not item["approved"]
            assert item["isolation"] == ISOLATION and item["request"]["level"] == "user"
            for key, expected in (("required", [] if role == "consumer" else ROLES[role]),
                                  ("optional", GRANTS if role == "consumer" else [])):
                assert sorted(map(encode, item["request"][key])) == sorted(map(encode, expected))
            grants = item["available"]
            assert sorted(map(encode, grants)) == sorted(map(encode, ROLES[role]))
            approval = dict(decision(item, "approve"), optional=item["request"]["optional"])
            result = review.call_json("permissions.decide", approval)
            assert result == dict(item, approved=grants, status="approved", revision=2)
            approvals[role] = result
    return approvals


def observer(broker, directory, identities):
    registration = dict(directory=str(directory), package=package("observer"))
    assert broker.call_json("observer.start", registration) is None
    before = dict(attempt=7, source=dict(card=0, connector=1), event=dict(stage="before"))
    after = dict(before, event=dict(stage="after", result=dict(status="no_frame")))
    assert broker.call_json("observer.observe", before) is None
    assert broker.call_json("observer.observe", after) is None
    assert check(broker, "observer.stop") is None
    denied(broker, "observer.observe", before, "no observer")
    host = dict(owner="fixture.owner", diagnostic=dict(level="Info", message="owner stopped observer"))
    worker = dict(owner=identities["observer"]["owner"],
                  diagnostic=dict(level="Info", message="observed attempt 7 with no frame"))
    assert broker.call_json("observer.log", [host["owner"], host["diagnostic"]]) is None
    deadline = time.monotonic() + 5
    while True:
        assert check(broker, "observer.flush") is None
        records = check(broker, "observer.diagnostics")
        if worker in records and host in records:
            break
        assert time.monotonic() < deadline, records
        time.sleep(.01)
    return worker["diagnostic"]["message"]


def retired(endpoint, prefix):
    # The signed consumer confirmed score 99 at sequence four while active.
    # The publisher grant has retired. Sequence numbers must not rewind.
    assert endpoint.call_json(prefix + "topic.latest", TOPIC) == {"Ok": None}
    assert endpoint.call_json(prefix + "topic.publish", dict(TOPIC, input=103)) == {"Ok": 5}
    observed = endpoint.call_json(prefix + "topic.next", dict(TOPIC, after=2))
    event = dict(sequence=5, publisher=CALLER, payload=103)
    assert observed == dict(after=5, result={"Ok": dict(event=event, missed=2)}), observed
    return observed


def signed(sdk, image, role=None):
    if os.name != "nt" and os.geteuid() == 0:
        raise RuntimeError("signed utility tests require an ordinary user")
    with workspace() as directory:
        database = str(directory / "personal-test.sqlite")
        path = directory / "graph.json"
        roles = ROLES if role is None else (("consumer", "provider") if role == "services" else (role,))
        identities = prepare(sdk, image, directory, roles)
        provider = dict(package=package("provider"), interface=MATH["id"], major=1)
        hook = dict(name="compute", timeout_ms=3000, participants=[dict(ENTRY, min_minor=0)])
        path.write_bytes(encode(dict(providers=[provider], hooks=[hook], topics=[dict(TOPIC, capacity=1)])))
        playback = directory / "playback.json"
        playback.write_bytes(encode(dict(package=package("encoder"))))
        approvals = authorize(sdk, directory, identities, database, path, playback)
        result = dict(roles=len(approvals))
        if "encoder" in approvals:
            result["encoded"] = signed_encoder(sdk, database, playback, approvals["encoder"])
        if "observer" in approvals:
            with sdk.open("broker", dict(database=database)) as broker:
                result["observer"] = observer(broker, directory, identities)
        if "consumer" not in approvals:
            return result
        graph = dict(database=database, caller="hostapp", grants=GRANTS, graph=str(path))
        consumer = dict(signed=dict(directory=str(directory), package=package("consumer")), grants=GRANTS)
        with sdk.open("broker", graph) as broker:
            assert broker.call_json("owner", [MATH["id"], 1]) == identities["provider"]["owner"]
            owner_calls(lambda method, value: broker.call_json("service." + method, value))
            result["broker"] = operation(sdk, directory, broker, "service.")
            assert broker.call_json("consumer", consumer) is None
            subsequent = retired(broker, "service.")
        files = {key: value if key == "id" else str(directory / value)
                 for key, value in package("consumer").items()}
        session = dict(path=str(path), caller="hostapp", grants=GRANTS, consumer_grants=GRANTS)
        options = dict(session=session, files=files, database=database)
        with sdk.open("packages", options) as packages:
            assert check(packages, "session.load") is None
            assert packages.call_json("session.provider_owner", [MATH["id"], 1]) == identities["provider"]["owner"]
            owner_calls(lambda method, value: packages.call_json("session.service." + method, value))
            result["packages"] = operation(sdk, directory, packages, "session.service.")
            assert check(packages, "module.verify_files")["artifact"] == identities["consumer"]["artifact"]
            assert check(packages, "session.run_consumer") is None
            assert retired(packages, "session.service.") == subsequent
            assert check(packages, "session.close") is None
            revoke = decision(approvals["consumer"], "revoke")
            assert packages.call_json("permissions.decide", revoke)["status"] == "revoked"
        play = dict(stream=STREAM, client="fixture", seat="test-seat")
        with sdk.open("broker", dict(graph, caller="moonlight", play=play)) as broker:
            request = dict(interface=dict(id=MATH["id"], major=1, min_minor=1),
                           operation="inc", input=78)
            bound = broker.call_json("service.call", request)
            assert bound == {"Ok": 79}, bound
            denied(broker, "consumer", consumer, "worker permission denied or revoked")
        return dict(result, live_score=99, retired=subsequent, play=bound, revoked=True)
