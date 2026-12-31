"""Trusted host graph with private, deterministic peers and no real devices."""
import json
import os
from pathlib import Path


def grant(interface, operation):
    return dict(interface=interface, major=1, operation=operation)


def run(Scenario):
    descriptor = dict(id="example.video", major=1, minor=1, operations=["bitrate", "reset"])
    visible = dict(descriptor, operations=["bitrate"])
    owner = "owner.video"
    entry = grant(descriptor["id"], "bitrate")
    hook = grant("streaming.hooks", "compute")
    request = dict(interface=dict(id=descriptor["id"], major=1, min_minor=0),
                   operation="bitrate", input=21)
    args = dict(entry, owner=owner, caller="builtin:stream", input=21)
    done = dict(decision=dict(disposition="Fulfilled"), result={"Ok": 42})
    grants = [entry, hook, grant("streaming.catalog", "list"),
              grant("streaming.events", "publish.score"), grant("streaming.events", "read.score")]
    s = Scenario("broker", dict(caller="stream", grants=grants))
    s.peer(owner + ".worker.run", descriptor, None)
    s.call("builtin", dict(owner=owner, init=True, descriptor=descriptor), None)
    s.call("hook", dict(name="compute", timeout_ms=1000, participants=[entry]), None)
    s.call("hook_grants", "compute", [hook, entry])
    s.call("display", ["example.display", "seat.primary"], None)
    rule = dict(origin="builtin:stream", provider="builtin:" + owner, entry=entry,
                effect=grant("streaming.display", "prepare"))
    s.call("delegate", rule, None)
    s.error("delegate_deferred", dict(rule=rule, ttl_ms=0), code=2,
            diagnostic=b"Deferred work requires a direct effect and a lifetime of 1 to 60000 ms")
    s.call("delegate_deferred", dict(rule=rule, ttl_ms=500), None)
    s.call("topic", dict(name="score", capacity=1), None)
    s.call("activate", result=None)
    s.error("topic", dict(name="late", capacity=1), diagnostic=b"session graph is sealed")
    s.call("owner", [descriptor["id"], 1], "builtin:" + owner)
    # The caller can see only its own operations, across a page boundary.
    sdk = dict(major=1, minor=0, client_crate="streaming-host-sdk")
    catalog = [visible, dict(sdk, id="streaming.catalog", operations=["list"]),
               dict(sdk, id="streaming.events", operations=["read.score", "publish.score"]),
               dict(sdk, id="streaming.hooks", operations=["compute"])]
    s.call("service.resolve", request["interface"], {"Ok": visible})
    s.call("service.available", request, {"Ok": True})
    s.call("service.catalog.list", None, {"Ok": catalog[:3]})
    s.call("service.catalog.discover", 8, [{"Ok": d} for d in catalog])
    s.call("service.call", dict(request, operation="reset"), {"Err": "Denied"})
    # Missing decisions cannot silently become successful completions.
    s.peer("provider.call", args, {"result": {"Ok": 42}})
    s.call("service.call", request, {"Err": "ProviderFailed"})
    for method in ("call", "call_reported", "invoke_raw", "invoke_reported_raw"):
        s.peer("provider.call", args, done)
        data = dict(request, input="21") if method.endswith("_raw") else request
        value = "42" if method.endswith("_raw") else 42
        if "reported" in method:
            value = dict(done, result={"Ok": value})
        s.call("service." + method, data, {"Ok": value})
    s.peer("provider.call", args, done)
    s.call("service.default", ["call", request], {"Ok": 42})
    # A host call cannot submit work for an absent upstream call or replay
    # an unissued deferred receipt, even with an immediate operation grant.
    for method in ("defer", "defer_raw", "run_deferred", "run_deferred_raw"):
        data = dict(request, input="21") if method.endswith("_raw") else request
        if method.startswith("run_"):
            data["id"] = [1] * 16
        s.call("service." + method, data, {"Err": "Denied"})
    s.call("service.hook.available", dict(name="compute"), {"Ok": True})
    for method in ("broadcast", "chain"):
        s.peer("provider.call", args, done)
        s.call("service.hook." + method, dict(name="compute", input=21),
               {"Ok": [dict(entry, reply={"Ok": done})]})
    event = dict(sequence=2, publisher="builtin:stream", payload=2)
    for n in (1, 2):
        s.call("service.topic.publish", dict(name="score", input=n), {"Ok": n})
    s.call("service.topic.latest", dict(name="score"), {"Ok": event})
    s.call("service.topic.next", dict(name="score", after=0),
           dict(after=2, result={"Ok": dict(event=event, missed=1)}))
    s.call("service.topic.next", dict(name="score", after=2), dict(after=2, result={"Ok": None}))
    s.run(subset=True)

    session = grant("streaming.session", "current")
    s = Scenario("broker", dict(caller="stream", grants=[entry, session]))
    s.call("builtin", dict(owner=owner, descriptor=descriptor), None)
    target = dict(id="example.status", major=1, min_minor=0)
    check = dict(owner="builtin:" + owner, entry=entry, target=target, operation="read")
    s.call("callback.permits", check, True)
    s.call("callback.permits", dict(check, owner="builtin:other"), False)
    s.call("unavailable", [descriptor["id"], 1, ["bitrate"]], None)
    s.call("callback.permits", check, False)
    s.call("monitor", result=None)
    s.call("service.call", request, {"Err": "Unavailable"})
    stream = dict(session_id=1, generation=3, resuming=False, app_id=1, width=1280,
                  height=720, fps=60, bitrate_bps=4000000, codec="H264", bit_depth="Eight",
                  chroma="Yuv420", hdr_requested=False, audio=False, audio_duration_ms=5,
                  controller=False, haptics_pcm=False)
    event = dict(phase="preparing", stream=stream)
    s.call("record", event, None)
    # Late retirement must not erase the next generation.
    s.call("record", dict(phase="ended", stream=dict(stream, generation=2)), None)
    empty = dict(active=None, paused=None, application=None)
    s.call("snapshot", result=dict(empty, revision=1, active=event))
    s.call("record", dict(event, phase="paused"), None)
    current = dict(interface=dict(id=session["interface"], major=1, min_minor=0), operation="current")
    s.call("service.call", current, {"Ok": dict(empty, revision=2, paused=stream)})
    s.call("record", dict(event, phase="ended"), None)
    s.call("snapshot", result=dict(empty, revision=3))
    notice = dict(level="Info", message="capture paused")
    s.call("observer.log", ["fixture.camera", notice], None)
    s.call("observer.flush", result=None)
    s.call("observer.diagnostics", result=[dict(owner="fixture.camera", diagnostic=notice)])
    s.run(subset=True)
    media(Scenario)


# Same public key and inert package signatures as src/broker/tests/signed.rs.
# No executable, publisher secret, driver, hardware access or approval.
def fixture(root, operation, signature):
    root.mkdir(exist_ok=True)
    key = "MCowBQYDK2VwAyEAxFW403XWbIvbElrQ8B3XMTajNbqS6bE6AmJeP8jXfdI="
    (root / "publisher.pem").write_text(f"-----BEGIN PUBLIC KEY-----\n{key}\n-----END PUBLIC KEY-----\n")
    privileges = dict(level="user", required=[grant("streaming.worker", operation)], optional=[])
    manifest = dict(version=2, drivers=[], reuse="independent", privileges=privileges)
    body = json.dumps(manifest, separators=(",", ":")).encode()
    image = b"fixture" + body + len(body).to_bytes(4, "little") + b"\x1fVIBESHINE-WORKER-MANIFEST\x1e"
    (root / "worker").write_bytes(image)
    (root / "worker.sig").write_bytes(bytes.fromhex(signature))
    package = dict(id="fixture.test", pinned_key="publisher.pem", signature="worker.sig", executable="worker")
    (root / "config.json").write_text(json.dumps(dict(package=package)))
    return dict(directory=str(root), package=package)


def pending(operation, role):
    # The SDK also binds the current worker account to the review, so the
    # complete scope string is intentionally not a fixed test constant.
    def check(raw):
        review = json.loads(raw)
        required = [grant("streaming.worker", operation)]
        return (review["scope"].startswith(role + " · ") and
                review["request"] == dict(level="user", required=required, optional=[]) and
                review["available"] == required and review["approved"] == [] and
                review["status"] == "pending" and review["owner"].endswith(":fixture.test"))
    return check


def processor_fixture(root):
    return fixture(root, "process",
                   "007fc72a9456a6940574c8310f8077b05dac8a3a59314991d1539834b0e7c796"
                   "2b0dc98d5be264fa9d08bb99e07a7ea0898ef78845badb59fc45c5cc52be7003")


def media(Scenario):
    root = Path.cwd()
    enc = fixture(root / "broker-encoder", "encoder",
                  "5d971bedd1b720722893f3ea15619a511830faf81170ba4aefd2bbe00421194d"
                  "b1828d0d0e3f46d6790878d8a4a56e90c0fd776ceea2f946c0d6006691f6230d")
    proc = processor_fixture(root / "broker-processor")
    path = str(root / "broker-encoder/config.json")
    entry = grant("example.video", "bitrate")
    s = Scenario("broker", dict(database=str(root / "broker.db"), grants=[entry]))
    s.call("encoder.package", path, dict(id="fixture.test", drivers=[]))
    s.call("encoder.bind", dict(signed=enc), None)
    s.call("encoder.review", result=pending("encoder", "video encoder"))
    s.call("encoder.close", result=None)
    s.call("encoder.from_config", dict(config=path, playback=True), "fixture.test")
    s.call("encoder.review", result=pending("encoder", "playback video encoder"))
    s.call("encoder.attempt", result=None)
    s.error("encoder.attempt", diagnostic=b"finish the current encoder attempt first")
    reason = "The signed provider could not launch with its approved resources"
    denied = {"Err": dict(kind="Unavailable", reason=reason, requirement=None, audit_id=None)}
    s.call("encoder.enumerate", result=denied)
    # A cached candidate can still be inspected. Neither probe nor direct
    # open can turn an unapproved playback attempt into a live session.
    config = dict(width=16, height=16, frame_rate=dict(numerator=60, denominator=1),
                  bitrate_bps=2000000, codec="H264", bit_depth="Eight", chroma="Yuv420",
                  color=dict(space="Bt709", range="Limited", hdr=None), slices_per_frame=1,
                  max_reference_frames=0, intra_refresh=False, low_latency=True, adapter=None,
                  input=dict(Cpu="Rgba8"), pyrowave=None, tuning={})
    route = dict(candidate="software", config=config)
    s.call("encoder.resource_reuse", route, "Independent")
    s.call("encoder.probe", route, denied)
    s.call("encoder.open", route, denied)
    s.error("encoder.poll", diagnostic=b"Open an encoder first")
    s.call("encoder.cleanup", result=None)
    s.call("encoder.end", result=None)
    s.call("encoder.close", result=None)

    blocked = b"worker is pending operator approval"
    if os.name == "nt":
        for method in ("review", "open", "process", "close"):
            s.error("processor." + method, code=3, diagnostic=b"unsupported operation")
    else:
        assignment = dict(signed=proc, render_node="/dev/dri/renderD129", resource="seat.video",
                          format=dict(width=1920, height=1080))
        s.call("processor.review", assignment,
               pending("process", "frame processor v1 · seat.video · /dev/dri/renderD129"))
        s.error("processor.open", assignment, code=2, diagnostic=blocked)
        s.error("processor.process", {}, diagnostic=b"no signed processor open")
        s.call("processor.close", result=None)
    s.error("observer.start", enc, code=2,
            diagnostic=b"worker level or required role capability is unsupported")
    s.error("observer.observe", dict(attempt=1, source=dict(connector=1), event=dict(stage="before")),
            diagnostic=b"no observer")
    s.call("observer.stop", result=None)

    # A verified package does not itself authorize a provider or a layer.
    # A pending required layer reserves the route so the base cannot run.
    provider = dict(signed=enc, interface="example.video", major=1)
    s.error("provider", provider, code=2, diagnostic=blocked)
    descriptor = dict(id="example.video", major=1, minor=0, operations=["bitrate", "reset"])
    s.call("builtin", dict(owner="owner.video", descriptor=descriptor), None)
    s.error("layer.retryable", dict(provider, operations=["reset"]), code=2, diagnostic=blocked)
    s.call("layer", dict(provider, operations=["bitrate"]), None)
    s.error("consumer", dict(signed=enc, grants=[]), code=2, diagnostic=blocked)
    s.call("service.call", dict(interface=dict(id="example.video", major=1, min_minor=0),
                                operation="bitrate", input=21), {"Err": "Unavailable"})
    s.run(subset=True)
