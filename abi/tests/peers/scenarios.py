"""Independent, in-memory peer expectations shared by all language bindings."""
import importlib
import io
import json
import os
from pathlib import Path
from struct import pack
import subprocess
import sys


CONTRACTS = Path(__file__).resolve().parents[2] / "contracts"


def encode(value):
    return value if isinstance(value, bytes) else json.dumps(value, separators=(",", ":")).encode()


def matches_json(data, expected):
    # Python equality alone considers e.g. the JSON number 1 and true equal.
    actual = json.loads(data)
    if os.name == "nt":
        # Rust's filesystem canonicalization uses Windows verbatim paths.
        # Allow only that exact prefix on absolute paths below this private
        # fixture directory. Keep all components and their case unchanged.
        prefix = "\\\\?\\"
        root = prefix + str(Path.cwd()) + "\\"

        def fixture_path(value):
            if isinstance(value, str) and value.startswith(root):
                return value[len(prefix):]
            if isinstance(value, dict):
                return {k: fixture_path(v) for k, v in value.items()}
            if isinstance(value, list):
                return [fixture_path(v) for v in value]
            return value

        actual = fixture_path(actual)
    return json.dumps(actual, sort_keys=True) == json.dumps(expected, sort_keys=True)


def check_wire(where, kind, payload):
    """Mixed and binary frames are validated by the specific scenario."""
    try:
        if kind == "empty" and payload:
            raise ValueError("expected zero bytes")
        if kind == "json":
            json.loads(payload.decode("utf-8"))
        elif kind == "text":
            payload.decode("utf-8")
    except ValueError as err:
        raise AssertionError(f"{where} violates {kind} contract, "
                             f"got {len(payload)} bytes: {payload[:160]!r}") from err


class Scenario:
    """Write requests and scripted peer replies in check.sh's private directory.

    Each consumer emits <method> <byte_count> LF and the raw bytes for every
    callback input, service result and host result in the order they happen.
    Only this driver knows the expected transcript.

    Use bytes for raw comparisons, (header, body) for JSON followed by LF
    and bytes, and ordinary values for JSON. The types bool and int accept
    a platform-dependent boolean or positive u64 clock sample. A custom
    predicate receives the raw bytes for compound samples with timestamps.
    """

    def __init__(self, domain, config=None, *, peer=True):
        self.domain = domain
        self.peer_enabled = peer
        self.calls = []
        self.locations = []
        self.inputs = {}
        self.retries = {}
        self.failures = set()
        self.call_events = {}
        self.responses = []
        self.expected = []
        Path("config").write_bytes(encode(config or {}))

    def peer(self, method, data=b"", reply=b""):
        self.expected.append((method, data))
        self.responses.append(encode(reply))

    def call(self, method, data=b"", result=b"", *, retry=None):
        """Callable data computes a request from prior successful replies by name."""
        if callable(data):
            self.inputs[len(self.calls)] = data
        else:
            Path(f"request{len(self.calls)}").write_bytes(encode(data))
        if retry is not None:
            self.retries[len(self.calls)] = retry
        self.call_events[len(self.expected) + 1] = len(self.calls)
        if os.environ.get("STREAMING_PEER_DETAILS"):
            site = sys._getframe(1)
            if site.f_code is Scenario.error.__code__:
                site = site.f_back
            self.locations.append((Path(site.f_code.co_filename).name, site.f_lineno))
        self.calls.append(method)
        self.expected.append((method, result))

    def error(self, method, data=b"", code=1, diagnostic=lambda message: len(message) > 0,
              *, retry=None):
        """Expect a failed call, including its diagnostic and exact C status."""
        self.failures.add(len(self.calls))
        self.call(method, data, diagnostic, retry=retry)
        self.expected.append(("!error", str(code).encode()))

    def run(self, prefix=None, *, omitted=(), subset=False, stdin=b"", stdout=None,
            stderr=None, wait_for_data=False, pass_fds=(), control=None, resources=False,
            unordered=False):
        contract = (CONTRACTS / f"{self.domain}.tsv").read_text(encoding="utf-8")
        formats = {name: (request, reply) for name, request, reply, _ in
                   (row.split("\t", 3) for row in contract.splitlines())}
        declared = set(formats)
        def contract_name(method):
            if method in declared:
                return method
            return next((p for p in declared if p.endswith("*") and
                         method.startswith(p[:-1]) and len(method) >= len(p)), method)

        tested = {"@open", *map(contract_name, self.calls)}
        required = tested if subset else declared
        if prefix is not None:
            required = {"@open"}
            prefixes = (prefix,) if isinstance(prefix, str) else prefix
            for start in prefixes:
                if start.startswith("media."):
                    required.update(("media.open", "media.close"))
                methods = {name for name in declared if name.startswith(start)}
                if not methods:
                    raise AssertionError(f"unknown {self.domain} method prefix {start}")
                required.update(methods)
        missing = required - tested
        if missing != set(omitted) or tested - declared:
            raise AssertionError(f"{self.domain} coverage changed, skipped {missing}, "
                                 f"unlisted {tested - declared}")
        for i, reply in enumerate(self.responses):
            Path(f"reply{i}").write_bytes(reply)
        command = [*sys.argv[1:], self.domain, *self.calls]
        env = os.environ.copy()
        env.pop("STREAMING_TEST_RESOURCES", None)
        if resources:
            env["STREAMING_TEST_RESOURCES"] = self.domain if resources is True else resources
        env.pop("STREAMING_TEST_NO_PEER", None)
        env.pop("STREAMING_TEST_WAIT_METHOD", None)
        env.pop("STREAMING_TEST_CONTROL_METHOD", None)
        if control is not None:
            # Send this method via a short-lived, peerless controller. Application
            # controllers use the exact one-shot reply from prepare_launch.
            assert control in self.calls and self.domain in ("client", "application")
            env["STREAMING_TEST_CONTROL_METHOD"] = control
        if wait_for_data:
            # One script timeout bounds startup and all polls together. An
            # empty successful worker read signals idle, never completion.
            env["STREAMING_TEST_WAIT_METHOD"] = {
                "security": "worker.read", "sandbox": "read"
            }[self.domain]
        if not self.peer_enabled:
            if self.responses:
                raise AssertionError("scripted callback without a peer")
            env["STREAMING_TEST_NO_PEER"] = "1"
        env.pop("STREAMING_TEST_INTERACTIVE", None)
        if unordered or self.inputs or self.retries:
            import interactive
            assert stdin == b"" and stdout is None
            result = interactive.run(self, command, env, stderr, pass_fds, encode, unordered)
        else:
            source = {"input": stdin} if isinstance(stdin, bytes) else {"stdin": stdin}
            result = subprocess.run(command, **source, stdout=subprocess.PIPE, stderr=stderr,
                                    timeout=30, env=env, pass_fds=pass_fds)
        trace = io.BytesIO(result.stdout if stdout is None else stdout(result.stdout))
        for number, (name, expected) in enumerate(self.expected, start=1):
            line = trace.readline().split()
            where = f"{self.domain} event {number}, expected {name}"
            if len(line) != 2 or line[0] != name.encode():
                raise AssertionError(f"{where}, got {line!r}")
            size = int(line[1])
            data = trace.read(size)
            if len(data) != size:
                raise AssertionError(f"{where}, truncated body")
            index = self.call_events.get(number)
            if index is not None and index not in self.failures:
                request, reply = formats[contract_name(name)]
                check_wire(f"{where} request", request, Path(f"request{index}").read_bytes())
                check_wire(f"{where} reply", reply, data)
            try:
                if expected is bool:
                    matches = data in (b"true", b"false")
                elif expected is int:
                    value = json.loads(data)
                    matches = type(value) is int and 0 < value < 2**64
                elif callable(expected):
                    matches = expected(data)
                elif isinstance(expected, tuple):
                    header, separator, body = data.partition(b"\n")
                    matches = separator and body == expected[1] and matches_json(header, expected[0])
                elif isinstance(expected, bytes):
                    matches = data == expected
                else:
                    matches = matches_json(data, expected)
            except (ValueError, TypeError, KeyError, IndexError) as err:
                raise AssertionError(f"{where}, failed to parse {data[:256]!r}") from err
            if not matches:
                raise AssertionError(f"{where}, expected {expected!r}, got {data!r}")
        if extra := trace.read():
            raise AssertionError(f"unexpected {self.domain} events {extra!r}")
        result.check_returncode()
        if report := os.environ.get("STREAMING_PEER_REPORT"):
            with Path(report).open("a", encoding="utf-8") as stream:
                for i, method in enumerate(self.calls):
                    outcome = "error" if i in self.failures else "ok"
                    print(self.domain, contract_name(method), outcome, file=stream, sep="\t")
        if details := os.environ.get("STREAMING_PEER_DETAILS"):
            from assertion_report import record
            record(Path(details), self, contract_name)


WAIT = pack("<Q", 500)
PACKET = pack("<BQ", 1, 42) + b"\xf8\xff\xfe"
FULFILLED = {"disposition": "Fulfilled"}


def discovery():
    # Qualification uses an all-feature build. Match the actual linked contracts
    # byte for byte through each binding, including replies larger than 8 KiB.
    s = Scenario("bridge")
    tables = sorted(CONTRACTS.glob("*.tsv"))
    s.call("domains", result=lambda data: sorted(json.loads(data)) == [p.stem for p in tables])
    s.error("catalog", b"missing", 3, b"unsupported operation")
    for path in tables:
        s.call("catalog", path.stem.encode(), path.read_bytes())
    folder = CONTRACTS.parent / "parity/constants"
    keys = (folder / "public.tsv").read_text(encoding="utf-8").splitlines()
    expected = {row[1] for line in keys if (row := line.split("\t"))[3] == "bridge.constants"}
    if os.name == "nt":
        # Linux-only definitions in src/constants and the GNU Windows additions.
        linux = {
            # Local filter snapshots are an optional Linux library export.
            # Windows imports independent worker executables only.
            "streaming_client_plugins::plugins::local::MAX_DATA",
            "streaming_host_encode::MODULE",
            "streaming_host_encode_pyrowave::PyroWaveProvider::PREPARE_RTX_HDR",
            "streaming_host_plugins::observers::MAX_CONFIG",
            "streaming_host_sdk::frame_processor::OPERATION",
            "streaming_host_sdk::stream::dmabuf::GammaLut::MAX_WIRE_BYTES",
            "streaming_host_sdk::stream::dmabuf::MAX_GAMMA_LUT_ENTRIES",
        }
        assert linux <= expected
        expected -= linux
        keys = (folder / "windows.tsv").read_text(encoding="utf-8").splitlines()
        expected.update(row[1] for line in keys if (row := line.split("\t"))[3] == "bridge.constants")
    def valid_constants(data):
        values = json.loads(data)
        processing = "streaming_host_sdk::session::processing::"
        return (set(values) == expected
                and values[processing + "GAMEPAD_FILTER"] == "session.gamepad_filter.v1"
                and values[processing + "HAPTICS_OBSERVE"] == "session.haptics_observe.v1"
                and values[processing + "PCM_FILTER"] == "session.pcm_filter.v1"
                and values[processing + "PCM_OBSERVE"] == "session.pcm_observe.v1"
                and values[processing + "GAMEPAD_OBSERVE"] == "session.gamepad_observe.v1"
                and values[processing + "samples::PcmObservation::MAX_FRAMES"] == 80
                and values["streaming_client_plugins::plugins::local::MAX_IMAGE"] == 3 * 1024 * 1024
                and values.get("streaming_client_plugins::plugins::local::MAX_DATA")
                == (None if os.name == "nt" else 128 * 1024))

    s.call("constants", result=valid_constants)
    s.run(prefix=("catalog", "domains", "constants"))


def audio():
    # A hook shortens the provider wait and edits one byte. Disabling it
    # restores both the requested timeout and unmodified packet.
    s = Scenario("audio", {"hooks": ["filter"]})
    s.peer("audio.open", reply=b"\0")
    s.call("open", result=b"\0")
    short = pack("<Q", 125)
    edited = PACKET[:-1] + b"\0"
    s.peer("audio.filter.before", WAIT, b"\3" + short)
    s.peer("audio.next_packet", short, PACKET)
    s.peer("audio.filter.after", PACKET, edited)
    s.call("next_packet", WAIT, edited)
    s.call("set_enabled", {"name": "filter", "enabled": False})
    following = pack("<BQ", 1, 43) + PACKET[9:]
    s.peer("audio.next_packet", WAIT, following)
    s.call("next_packet", WAIT, following)
    s.peer("audio.cleanup")
    s.call("cleanup")
    s.peer("audio.open", reply=b"\0")
    s.call("open", result=b"\0")
    s.peer("audio.cleanup")  # close must retire the reopened stream exactly once
    s.run()


def hooks():
    # The consumer calls the scoped continuation synchronously. The provider
    # must run inside that callback, before the caller receives its result.
    s = Scenario("hooks")
    s.call("is_empty", result=True)
    s.call("append", {"handlers": [{"kind": "push", "name": "wrap"}]}, None)
    s.call("guard", "approved", None)
    s.call("len", result=1)
    request, result = b"\x80\0\xff", b"\x01\xff\0"
    framed = encode({"result": "data", "decision": FULFILLED}) + b"\n" + result
    s.peer("hooks.guard.approved", reply=b"\1")
    s.peer("hooks.enter.wrap", request)
    s.peer("hooks.provider", request, framed)
    s.expected.append(("hooks.next", b"\0" + result))
    s.call("run", request, framed)
    s.call("lost", result=0)
    s.run()


def usbip():
    # Use the USB/IP 1.1.1 wire format for a synthetic import and a short
    # interrupt IN transfer. No physical device, local daemon or socket.
    s = Scenario("usbip")
    for name in ("available", "attach", "finished", "close"):
        s.error("macos." + name, code=3, diagnostic=b"unsupported operation")
    s.error("macos.forward", dict(vendor=4617, product=1), 3, b"unsupported operation")
    info = {
        "path": "/usb/2-7", "bus_id": "2-7", "bus": 2, "number": 7, "speed": 2,
        "vendor": 4617, "product": 1, "revision": 3, "class": [0, 0, 0],
        "configuration": 1, "configurations": 1, "interfaces": [],
    }
    desc = pack(">256s32sIIIHHH6B", b"/usb/2-7", b"2-7", 2, 7, 2, 4617, 1, 3, 0, 0, 0, 1, 1, 1)
    listed = dict(info, interfaces=[[3, 0, 0]])
    interface = b"\x03\0\0\0"

    def listing(stream):
        s.peer(f"{stream}.write", pack(">HHI", 0x111, 0x8005, 0), 8)
        s.peer(f"{stream}.flush")
        s.peer(f"{stream}.read", 8, pack(">HHI", 0x111, 5, 0))
        s.peer(f"{stream}.read", 4, pack(">I", 1))
        s.peer(f"{stream}.read", 312, desc)
        s.peer(f"{stream}.read", 4, interface)
        s.peer(f"{stream}.close")

    def claim(stream):
        s.peer(f"{stream}.write", pack(">HHI", 0x111, 0x8003, 0), 8)
        s.peer(f"{stream}.write", pack("32s", b"2-7"), 32)
        s.peer(f"{stream}.flush")
        s.peer(f"{stream}.read", 8, pack(">HHI", 0x111, 3, 0))
        s.peer(f"{stream}.read", 312, desc)

    s.peer("wire.open", {"method": "list"}, True)
    listing("wire")
    s.call("list", result=[listed])
    s.peer("wire.open", {"method": "import", "bus_id": "2-7"}, True)
    claim("wire")
    s.call("import", {"bus_id": "2-7"}, info)
    s.call("device", result=info)
    s.peer("wire.live", reply=True)
    s.peer("wire.write", pack(">12I", 1, 1, 0x20007, 1, 2, 0, 4, 0, 0, 1, 0, 0), 48)
    s.peer("wire.flush")
    s.peer("wire.read", 48, pack(">12I", 3, 1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0))
    s.peer("wire.read", 2, b"\0\xff")
    s.call("submit", {"endpoint": 2, "input": True, "interval": 1, "length": 4},
           {"status": 0, "actual": 2, "data": [0, 255]})
    # An isochronous transfer returns a short first packet and a separate
    # device error on the second, preserving the overall success status.
    s.peer("wire.live", reply=True)
    s.peer("wire.write", pack(">12I", 1, 2, 0x20007, 1, 2, 0, 7, 99, 2, 0, 0, 0), 48)
    s.peer("wire.write", pack(">8I", 0, 4, 0, 0, 4, 3, 0, 0), 32)
    s.peer("wire.flush")
    s.peer("wire.read", 48, pack(">12I", 3, 2, 0, 0, 0, 0, 2, 99, 2, 1, 0, 0))
    s.peer("wire.read", 2, b"\xff\0")
    s.peer("wire.read", 16, pack(">4i", 0, 4, 2, 0))
    s.peer("wire.read", 16, pack(">4i", 4, 3, 0, -32))
    s.call("submit_iso", {"transfer": {"endpoint": 2, "input": True, "length": 7},
                          "start_frame": 99, "lengths": [4, 3]},
           {"status": 0, "actual": 2, "data": [255, 0], "packets": [[2, 0], [0, -32]]})
    s.peer("wire.close")
    s.call("disconnect")

    # Listing a non-advertised device must return zero entries.
    s.peer("wire.open", {"method": "serve", "advertise": False}, True)
    s.peer("device.info", reply=listed)
    s.peer("wire.read", 8, pack(">HHI", 0x111, 0x8005, 0))
    s.peer("wire.write", pack(">HHI", 0x111, 5, 0), 8)
    s.peer("wire.write", pack(">I", 0), 4)
    s.peer("wire.flush")
    s.peer("wire.close")
    s.call("serve", {}, "list")

    # Forwarding checks both local streams. Only a redacted device path
    # and bus ID can reach the remote service, even in this mock exchange.
    selection = {"bus_id": "2-7", "vendor": 4617, "product": 1}
    redacted = pack("256s32s", b"/usb/1-1", b"1-1") + desc[288:]
    intro = b"USBFWD01" + redacted + interface
    s.peer("wire.open", {"method": "forward.export", "selection": selection}, True)
    for op, request in (("list", listing), ("import", claim)):
        s.peer("wire.live", reply=True)
        s.peer("local.open", op, True)
        s.peer("local.is_loopback", reply=True)
        request("local")
    s.peer("wire.live", reply=True)
    s.peer("wire.write", intro, len(intro))
    s.peer("wire.flush")
    s.peer("wire.live", reply=True)
    s.peer("wire.read", 4, b"\xff" * 4)
    s.peer("local.close")
    s.peer("wire.close")
    s.call("forward.export", selection)

    private = dict(selection, bus_id="9-1")
    s.peer("wire.open", {"method": "forward.accept", "selection": private}, True)
    s.peer("wire.read", 8, b"USBFWD01")
    s.peer("wire.read", 312, redacted)
    s.peer("wire.read", 4, interface)
    s.call("forward.accept", private)
    s.peer("local.open", reply=True, data="receiver")
    s.peer("local.is_loopback", reply=True)
    s.peer("wire.live", reply=True)
    s.peer("local.read", 8, pack(">HHI", 0x111, 0x8005, 0))
    s.peer("local.write", pack(">HHI", 0x111, 5, 0), 8)
    s.peer("local.write", pack(">I", 0), 4)
    s.peer("local.flush")
    s.peer("local.close")
    s.call("forward.serve", result="list")
    s.peer("wire.close")
    s.call("disconnect")
    s.run()


def sound():
    s = Scenario("sound")
    if os.name == "nt":
        s.peer("sound.authorize_inspection", {}, False)
        s.error("desktop.inspect", code=2, diagnostic=b"desktop audio inspection denied")
    else:
        s.error("desktop.inspect", code=3, diagnostic=b"unsupported operation")
    # Exercise the permission decision without starting any desktop capture.
    warning = {"warning": "Desktop audio denied", "reason": "No session grant",
               "outcome": "The host did not start capture", "operation": "audio.open",
               "action": "FailOperation", "audit_id": 35}
    decision = encode({"disposition": {"Changed": "FailOperation"}, "explanation": warning})
    platform = "windows" if os.name == "nt" else "linux"
    s.peer("sound.authorize", {"duration_ms": 5, "plan": None, "platform": platform},
           {"status": "denied", "reason": warning["reason"], "audit_id": 35})
    s.peer("sound.diagnostic", warning)
    s.call("desktop.open", {"duration_ms": 5}, pack("<BI", 0x82, len(decision)) + decision)
    plan = {"left_percent": 50, "right_percent": 0}
    s.call("processing.open", plan)
    s.peer("sound.plan_active", plan, True)
    s.call("processing.apply", pack("<hh", -32768, 32767), pack("<hh", -16384, 0))
    s.call("cleanup")
    s.peer("audio.open", reply=b"\0")
    s.call("checked.open", result=b"\0")
    s.peer("audio.next_packet", WAIT, PACKET)
    s.call("next_packet", WAIT, PACKET)
    s.peer("audio.cleanup")
    s.call("cleanup")
    s.run()


def clipboard():
    s = Scenario("clipboard", {
        "provider": "peer", "device_handle": "fixture-1",
        "grant": {"owner": "example.host", "operations": ["read", "write"]},
    })
    policy = {
        "service": "streaming.desktop-text", "provider": "peer",
        "caller": "example.host", "device_handle": "fixture-1",
    }
    s.call("descriptor", result={"id": policy["service"], "major": 1, "minor": 0,
                                 "operations": ["read", "write"]})
    text = "synthetic 🎮\r\n"
    data = text.encode()
    s.peer("clipboard.authorize", dict(policy, operation="read", probe=True, bytes=0), True)
    s.peer("clipboard.available", reply=True)
    s.call("available", b"read", True)
    s.peer("clipboard.authorize", dict(policy, operation="write", probe=False, bytes=len(data)), True)
    s.peer("clipboard.write", data)
    s.call("write", data, {"result": {"Ok": ""}, "decision": FULFILLED})
    s.peer("clipboard.authorize", dict(policy, operation="read", probe=False, bytes=0), True)
    s.peer("clipboard.read", reply=data)
    s.call("read", result={"result": {"Ok": text}, "decision": FULFILLED})
    s.run()


def scheduling():
    s = Scenario("scheduling")
    s.call("available", result=bool)
    # An ordinary host pin cannot be used for installed launcher handoff.
    if os.name == "nt":
        s.error("handoff", code=3, diagnostic=b"unsupported operation")
    else:
        s.error("handoff", diagnostic=b"missing resource or wrong kind")
    for operation in ("adopt", "raise"):
        s.peer("scheduling.authorize", operation.encode(), False)
        s.error(operation, code=2, diagnostic=b"host declined scheduling operation")
    s.peer("scheduling.authorize", b"device", True)
    s.peer("scheduling.create_device", reply=b"receipt\0\xff")
    s.call("device", result=b"receipt\0\xff")
    s.run(resources=True)


def native_hooks():
    # The same compiled C provider receives every observation on the opening
    # thread. Its final message counts valid records observed at each callback.
    package = str(Path("hook-package").resolve())
    private = str(Path("hook-data").resolve())
    Path(private).mkdir(exist_ok=True)
    config = dict(id="org.example.hooks", version="1.0.0", bundled_plugins=package)
    s = Scenario("native", dict(config, private_data=private))
    s.peer("native.authorize", dict(config, contract="session-hooks/1"), True)
    s.call("media.open", {"contract": "session-hooks/1", "width": 640}, 1)
    caps = ("connected block arrival decoded presentation clock message poll result "
            "gap prepare counters extended").split()
    s.call("media.hook.capabilities", 0, dict.fromkeys(caps, True))
    s.call("media.hook.prepare", b"0\n{}", 1)
    s.call("media.hook.connected", b'0\n{"n": 12}', None)
    s.call("media.hook.block", [0, [7, 1, 3, 6, 2, 5, 1, 2]], None)
    arrival = [0, dict(frame=7, rtp=9, bytes=3, idr=1, rtt_ms=21, variance_ms=2,
                       first_us=180, assembled_us=200)]
    s.call("media.hook.arrival", encode(arrival) + b"\n", None)
    s.peer("native.observe_units", arrival, True)
    s.call("media.hook.arrival", encode(arrival) + b"\n\0\n\xff", None)
    s.call("media.hook.decoded", [0, dict(frame=7, rtp=9, submitted_us=222, output_us=254)], None)
    s.call("media.hook.presentation", [0, dict(kind=0, id=33, accepted=1, frame=7)], None)
    s.call("media.hook.presentation", [0, dict(kind=3, time_us=378)], None)
    s.call("media.hook.clock", [0, dict(position=2**61, time_us=23, rate=48000, discontinuity=7)], None)
    s.call("media.hook.message", b"[0,72]\n\0\n\xff", None)
    s.call("media.hook.gap", [0, 2**62], None)
    totals = dict(outcomes=[[0]*5, [0]*5, [1, 6, 2, 5, 1], [0]*5],
                  frames_complete=17, wire_bytes=2**61)
    s.call("media.hook.counters", [0, totals], None)
    s.call("media.hook.poll", [0, 0, 32], None)
    route = b'{"operation":"read"}'
    s.call("media.hook.poll", [0, 2, 32],
           (dict(kind=2, length=len(route), message=0, tag=22), route))
    s.call("media.hook.result", b"[0,22,true]\n{}", None)
    s.call("media.hook.poll", [0, 3, 32], (dict(kind=1, length=0, message=11, tag=23), b""))
    s.call("media.hook.result", b"[0,23,false]\n", None)
    observed = bytes([1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0])
    s.call("media.hook.poll", [0, 1, 32],
           (dict(kind=1, length=16, message=65537, tag=21), observed))
    s.call("media.hook.result", b"[0,21,true]\n", None)
    s.call("media.close", result=None)
    s.run(prefix="media.hook.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with Python assertions enabled")
    if len(sys.argv) < 2:
        raise SystemExit("Run tests/peers/check.sh in the ABI checkout")
    from native_factories import native_factories
    from native_frames import native_frames
    from native_layers import native_layers
    from native_outputs import native_outputs
    from native_pacing import native_pacing
    from native_pads import native_pads
    from native_resources import native_resources
    from native_stream import native_stream

    for scenario in (discovery, audio, hooks, usbip, sound, clipboard, scheduling, native_hooks):
        scenario()
    # Keep the suite explicit. A removed fixture must fail conformance.
    for name in (
        "admission", "application", "broker", "client", "client_share", "common", "control", "desktop",
        "desktop_worker", "device", "diagnostic", "display", "encoder", "extension", "hdr",
        "host_share", "interface", "isolated_media", "isolated_worker", "keymap", "manager",
        "manager_updates", "package", "platform", "portable_playback", "processor", "publication",
        "repository", "security", "session", "session_worker", "signed_encoder", "signed_player",
        "state", "update", "worker_stdio",
    ):
        importlib.import_module(f"{name}_cases").run(Scenario)
    if os.environ.get("STREAMING_LOOPBACK_SCENARIO") == "1":
        import linux_client
        import linux_network
        import plugin_repository_cases
        linux_network.run(Scenario)
        linux_client.run(Scenario)
        plugin_repository_cases.run(Scenario)
    if os.environ.get("STREAMING_TEST_I915_NODE"):
        import processor_gpu_cases
        processor_gpu_cases.run(Scenario)
        if os.environ.get("STREAMING_WORKER_SCENARIO") == "1":
            import signed_processor_cases
            signed_processor_cases.run(Scenario)
    for scenario in (native_factories, native_frames, native_layers, native_outputs, native_pacing,
                     native_pads, native_resources, native_stream):
        scenario(Scenario)
