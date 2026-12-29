"""Signed CPU encoder on both systems and direct Linux media channel checks."""
from contextlib import contextmanager
import json
import socket
import subprocess
from time import monotonic

from encoder_cases import CATALOG, COMPLETE, OK, OUTPUT, PENDING, ROUTE, completion
from isolated_media_cases import DESCRIPTOR, ENCODER, HINTED, MARKED
from transport import TIMEOUT, approved, check


@contextmanager
def trusted(sdk, image):
    grant, child = socket.socketpair()
    local, service = socket.socketpair()
    media, remote = socket.socketpair()
    with grant, child, local, service, media, remote:
        socket.send_fds(grant, [b"E"], [remote.fileno()])
        remote.close()
        env = dict(STREAMING_ENCODER_CHANNEL="1", STREAMING_SCOPED_CALLS="0")
        with subprocess.Popen([str(image)], stdin=service, stdout=service,
                              stderr=child, env=env) as process:
            service.close()
            child.close()
            try:
                channels = dict(control_fd=local.fileno(), media_fd=media.fileno(), timeout_ms=5000)
                with sdk.open("encoder", dict(provider="worker", channels=channels)) as endpoint:
                    yield endpoint, ""
                assert process.wait(timeout=TIMEOUT) == 0
                grant.settimeout(TIMEOUT)
                assert not grant.recv(4096), "encoder worker reported an error"
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=TIMEOUT)


@contextmanager
def isolated(sdk, image):
    config = dict(policy=dict(rules=[dict(operation=ENCODER, access="ordinary")]),
                  resources=dict(encoder_channel=dict(timeout_ms=5000)))
    with sdk.open("sandbox", config) as review:
        resources = check(review, "resources")
        assert resources["operations"] == [ENCODER] and resources["paths"] is None
        scope = resources["scope"]
        selected = json.loads(scope)["sandbox"]
        assert selected["native"] is False
        assert selected["resources"]["encoder_channel"] == config["resources"]["encoder_channel"]
    with approved(sdk, image, config, [ENCODER], scope) as (sandbox, status):
        assert check(sandbox, "activation") == dict(status, confirmed=True)
        yield sandbox, "encoder."
        assert check(sandbox, "active") is False
        assert check(sandbox, "retire") is None


def frames(provider, prefix, *, broker):
    launch = monotonic()
    result = check(provider, prefix + "enumerate")
    if broker:
        print(f"signed encoder enumerate_ms={(monotonic() - launch) * 1000:.0f}", flush=True)
    assert result == CATALOG, result
    if broker:
        assert provider.call_json(prefix + "resource_reuse", ROUTE) == "Independent"
    assert provider.call_json(prefix + "probe", ROUTE) == OK
    if not broker:
        assert check(provider, prefix + "handoff") == OK
    assert provider.call_json(prefix + "open", ROUTE) == OK
    settings = dict(enabled=True, sdr_brightness=0, contrast=-20, saturation=0,
                    middle_gray=50, peak_brightness=1200)
    assert provider.call_json(prefix + "control", dict(SetRtxHdr=settings)) == completion("Applied")
    assert provider.call_json(prefix + "control", "RequestKeyframe") == completion("Applied")
    assert check(provider, prefix + "submit", HINTED) == completion(True)
    assert provider.call(prefix + "poll") == PENDING
    assert check(provider, prefix + "output_due") == {"Ok": True}
    if broker:
        assert check(provider, prefix + "readiness") is True
    header, data = provider.call(prefix + "poll").split(b"\n", 1)
    assert json.loads(header) == OUTPUT and data == MARKED + b"\x0c"
    assert check(provider, prefix + "output_due") == {"Ok": False}
    assert provider.call(prefix + "drain") == COMPLETE
    return dict(output=json.loads(header), bytes=data.hex())


def encoder(sdk, context):
    results = []
    for close in ("shutdown", "cleanup"):
        with context() as (provider, prefix):
            assert check(provider, prefix + "descriptor") == DESCRIPTOR
            results.append(frames(provider, prefix, broker=False))
            assert check(provider, prefix + close) is None
    assert results[0] == results[1]
    return dict(version=[DESCRIPTOR["major"], DESCRIPTOR["minor"]], **results[0])


def signed_encoder(sdk, database, path, approval):
    with sdk.open("broker", dict(database=database)) as provider:
        config = dict(config=str(path), playback=True)
        assert provider.call_json("encoder.from_config", config) == "fixture.encoder"
        assert dict(check(provider, "encoder.review"), isolation=approval["isolation"]) == approval
        assert check(provider, "encoder.attempt") is None
        result = frames(provider, "encoder.", broker=True)
        for action in ("cleanup", "end", "close"):
            assert check(provider, "encoder." + action) is None
        return result
