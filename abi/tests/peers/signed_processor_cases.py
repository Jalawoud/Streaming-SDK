"""Opt-in disposable frames for signed and directly supervised User workers."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from processor_gpu_cases import SHAPE, completed, surfaces
from signed_encoder_cases import BLOCKED, ISOLATION, PROCESS, decision, metadata, owner, signed


def approve(Scenario, config, assignment):
    reviewed = {}
    worker = metadata("processor")
    node = assignment["render_node"]
    expected = f"frame processor v1 · fixture.frame · {node} · 64x64 linear XRGB8888 sRGB · capacity 1 · "

    def pending(raw):
        reviewed.update(json.loads(raw))
        return (reviewed["owner"] == owner("processor")
                and reviewed["artifact"] == worker["artifact"]
                and reviewed["scope"].startswith(expected)
                and reviewed["request"] == worker["privileges"]
                and reviewed["available"] == [PROCESS] and not reviewed["approved"]
                and reviewed["revision"] == 1 and reviewed["status"] == "pending")

    s = Scenario("broker", config)
    s.call("processor.review", assignment, pending)
    s.error("processor.open", assignment, 2, BLOCKED)
    s.run(subset=True)

    accepted = dict(reviewed, approved=[PROCESS], status="approved", revision=2)
    s = Scenario("packages", config)
    s.call("permissions.list", result=[dict(reviewed, isolation=ISOLATION)])
    s.call("permissions.decide", decision(reviewed, "approve"), dict(accepted, isolation=ISOLATION))
    s.run(subset=True)
    return accepted


def broker(Scenario, config, node):
    assignment = dict(signed=signed("processor"), render_node=node,
                      resource="fixture.frame", format=SHAPE)
    approved = approve(Scenario, config, assignment)
    with surfaces() as (request, fds):
        s = Scenario("broker", config)
        s.call("processor.review", assignment, approved)
        s.call("processor.open", assignment, None)
        s.call("processor.process", request, completed)
        s.call("processor.close", result=None)
        s.error("processor.process", {}, diagnostic=b"no signed processor open")
        s.run(subset=True, pass_fds=fds)

    # Only the temporary assignment is revoked. Its unchanged package cannot reopen.
    revoked = dict(approved, revision=3, status="revoked", approved=[])
    s = Scenario("packages", config)
    s.call("permissions.decide", decision(approved, "revoke"), dict(revoked, isolation=ISOLATION))
    s.run(subset=True)
    s = Scenario("broker", config)
    s.call("processor.review", assignment, revoked)
    s.error("processor.open", assignment, 2, b"worker permission denied or revoked")
    s.run(subset=True)


def sandbox(Scenario, node):
    binding = dict(render_node=node, format=SHAPE, timeout_ms=5000)
    config = dict(policy=dict(rules=[dict(operation=PROCESS, access="user_only")]),
                  resources=dict(processor=binding))
    identity = dict(owner="fixture.processor", revision=1)

    def review(raw):
        resources = json.loads(raw)
        identity["scope"] = resources["scope"]
        selected = json.loads(identity["scope"])["sandbox"]
        return (resources["operations"] == [PROCESS] and resources["paths"] is None
                and selected["native"] is False and selected["resources"]["processor"] == binding)

    s = Scenario("sandbox", config)
    s.call("resources", result=review)
    s.run(subset=True)

    status = dict(identity, active=True, confirmed=False, level="user",
                  snapshot=dict(level="user", revision=1, operations=[PROCESS]))
    with surfaces() as (request, fds):
        s = Scenario("sandbox", config)
        s.call("activate", dict(identity, request=dict(required=[PROCESS]), approved=[PROCESS]), True)
        s.peer("sandbox.image", status, Path("worker-processor").read_bytes())
        s.call("spawn", result=True)
        s.call("activation", result=dict(status, confirmed=True))
        s.call("processor.process", request, completed)
        s.call("active", result=True)
        s.call("revoke", result=True)
        s.error("processor.process", {}, 2, b"media worker approval withdrawn")
        # Retirement races the revocation watcher. The retiring owner alone
        # receives the process exit status. Verify the deterministic state
        # here and let the binding close the worker along with its endpoint.
        s.call("active", result=False)
        s.call("status", result=dict(status, active=False, confirmed=True))
        s.run(subset=True, pass_fds=fds)


def run(Scenario):
    node = os.environ["STREAMING_TEST_I915_NODE"]
    with TemporaryDirectory(dir=Path.cwd()) as root:
        broker(Scenario, dict(database=str(Path(root, "processor.db"))), node)
    sandbox(Scenario, node)
