"""Drive the public presenter policy with synthetic timing and a peer canvas."""
from pathlib import Path
import os


def native_pacing(Scenario):
    private, package = Path("pacing-data").resolve(), Path("pacing-package").resolve()
    private.mkdir(exist_ok=True)
    config = dict(id="org.example.pacing", version="1.0.0", bundled_plugins=str(package))
    s = Scenario("native", dict(config, private_data=str(private)))
    s.peer("native.authorize", dict(config, contract="video-pacing/1"), True)
    s.call("pacing.load", result=None)
    status = dict(open=False, proposals=True, running=["core.vrr"])
    s.call("pacing.status", result=status)
    s.call("pacing.open", [60, 120, 1, 1, 1, 0, 1, 1000, 9950, 120, 500, 1], None)
    s.call("pacing.status", result=dict(status, open=True))
    if os.name == "nt":
        s.error("pacing.planner", code=3, diagnostic=b"unsupported operation")
    else:
        s.call("pacing.planner", result=list(os.fsencode(package / "core.vrr.so")))
    caps = ("capture_window comparison compatible effective_plan gpu_service "
            "intended_interval proposal queue_horizon recovery repaint_stats "
            "score timed_ready timed_slot detail apply_setting").split()
    s.call("pacing.capabilities", result=dict.fromkeys(caps, True))
    s.peer("native.pacing", b"sample", b"policy")
    s.call("pacing.borrow", b"sample", b"policy")

    # The replacement example adds a fixed 9 ms to the supplied time.
    s.call("pacing.plan", [{}, [1000, 1111]], [10111, 1])
    s.call("pacing.prepared", [1, 1000], [])
    s.call("pacing.commit", [1, 1000, 1, 0, 1100], [])
    s.call("pacing.feedback", [1, 1010, 2, 3, 1100], [])
    s.call("pacing.displayed", [1, 1111, 1111], [])
    s.call("pacing.timed_slot", result=[10111])
    point = dict(frame=10111, submitted_us=1111, target_interval_us=0,
                 submit_interval_us=0, display_interval_us=0, buffer_us=0,
                 target_us=0, extra_us=0, network_offset_us=0, decode_offset_us=0,
                 producer_offset_us=-13, valid=0, display_kind=0)
    s.call("pacing.points", [1111, 1], [point])
    s.call("pacing.disjoint", result=[])
    s.call("pacing.timed_slot", result=[0])

    # Check signed offsets, the optional window and reader detachment.
    s.call("pacing.clock_peer", True, None)
    for method in ("capture_base", "capture_window", "capture_stats"):
        s.peer("native.pacing.clock", 100, [-8, 3, 7])
        window = [] if method == "capture_base" else [1, 1, 2, 3, 4]
        s.call("pacing." + method, [100], [92, 0, 3, 7, 0, 0, 0] + window)
    s.call("pacing.clock", None, None)
    s.call("pacing.capture_base", [100], [0] * 7)
    s.call("pacing.clock_peer", False, None)

    stats = [0] * 18
    stats[5] = 100
    effective = stats.copy()
    effective[3] = 50
    s.call("pacing.snapshot", [100, 0], stats)
    s.call("pacing.effective_plan", stats, effective)
    s.call("pacing.hud", [100, 1], dict(text="Sample 100", stats=effective))
    s.call("pacing.score", [123], [2, 1, 0, 0, 123, 0, 0, 0, 0])
    s.call("pacing.repaint_stats", result=[3, 1, -6, 2])
    s.call("pacing.gpu_service", [100, 120, 200], [])
    s.call("pacing.queue_horizon", [30], [250])
    s.call("pacing.repair_needed", result=[1])
    s.call("pacing.timed_ready", [1, 120, 200, 30, 300], [])
    s.call("pacing.intended_interval", result=[80])
    detail = dict(id=17, submitted_us=80, rtp=0, flags=16, queue_us=0,
                  drawing_us=0, buffer_us=9000, lateness_us=0, lead_us=0,
                  host_jerk_us=0, correction_us=-450, vblank_wait_us=0,
                  trim_us=0, error_us=0)
    s.call("pacing.detail", result=detail)
    s.call("pacing.apply_setting", ["lead_us", 500], True)
    s.call("pacing.detail", result=dict(detail, buffer_us=500))
    s.call("pacing.graph_peer", 0, 0)
    s.peer("native.pacing.label", ["sample", 80, 12, 0])
    s.peer("native.pacing.line", [-1, 2, 3, 4, 0x123456, 2])
    s.call("pacing.graph_peer", 1, 1)
    s.call("pacing.propose", [{}, [1, 2, 1, 66, 4, 0]], [66, 1])
    s.call("pacing.reset", result=[])
    s.call("pacing.close", result=None)
    s.call("pacing.unload", result=None)
    # The native canvas form takes a registered StreamingGraphCanvas pointer.
    # The peer form above checks the same draw with portable callbacks.
    s.run(prefix="pacing.", omitted={"pacing.graph"})
