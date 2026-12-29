# Receive the sealed image once on the private diagnostic socket. The worker
# inherits stderr for diagnostics and the optional queued media descriptor.
# stdin and stdout remain available for the provider or consumer protocol.
# In this fresh interpreter, discard every unrelated inherited descriptor.
import fcntl
import os
import resource
import socket
import sys

# Older Python builds close each number individually. Bound the sweep by
# the highest open descriptor in this single-threaded Linux bootstrap.
os.closerange(3, max(map(int, os.listdir("/proc/self/fd"))) + 1)
os.umask(0o077)


def descriptor(channel, tag, *, image=True):
    marker, fds, flags, _ = socket.recv_fds(channel, 1, 1)
    if marker != tag or len(fds) != 1 or flags & socket.MSG_CTRUNC:
        sys.exit("missing private launch descriptor")
    fd = fds[0]
    if image:
        seals = fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL
        if fcntl.fcntl(fd, fcntl.F_GET_SEALS) & seals != seals:
            sys.exit("worker snapshot is not immutable")
    os.set_inheritable(fd, image)
    return fd


channel = socket.socket(fileno=2)
image = descriptor(channel, b"I")
channel.detach()
if image != 3:
    os.dup2(image, 3)
    os.close(image)
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
args = sys.argv[1:]
approval = None
if args[0] == "--account":
    uid, gid = map(int, args[1:3])
    args = args[3:]
    if os.geteuid() == 0:
        os.setgroups([])
        os.setresgid(gid, gid, gid)
        os.setresuid(uid, uid, uid)
        if os.getgroups():
            sys.exit("worker retained supplementary groups")
    if os.getresuid() != (uid,) * 3 or os.getresgid() != (gid,) * 3:
        sys.exit("worker account setup failed")
if args[0] == "--broker-only":
    count = int(args[1])
    if count not in range(9):
        sys.exit("invalid library count")
    args = args[2:]
    channel = socket.socket(fileno=2)
    mounts = ["--setenv", "STREAMING_UNIT_COUNT", str(count)] if count else []
    for index in range(count):
        fd = descriptor(channel, b"L")
        mounts += ["--perms", "0400", "--ro-bind-data", str(fd), f"/unit/{index}.so"]
    approval = descriptor(channel, b"A", image=False)
    channel.detach()
    at = args.index("--remount-ro")
    args[at:at] = mounts
if args[0] == "--client-plugin":
    args = client_plugin(args[1], args[2:])
if args[0] == "--processor":
    # A frame processor receives exactly one approved render device and its
    # VA-API runtime. It cannot request custom libraries or a fallback device.
    config = {"render_node": args[1], "libraries": []}
    args = args[2:]
    at = args.index("--remount-ro")
    args[at:at] = encoder_mounts(config, processor=True)
if args[0] == "--gpu":
    # Explicit device grants never silently change to a different backend.
    config = json.loads(args[1])
    args = args[2:]
    at = args.index("--remount-ro")
    try:
        args[at:at] = encoder_mounts(config, require_device=True)
    except (OSError, ValueError, subprocess.SubprocessError):
        emit_encoder_warning("The approved GPU could not be provisioned",
                             "This worker will not start. Other providers remain available.")
        sys.exit(1)
if args[0] == "--encoder":
    config = json.loads(args[1])
    args = args[2:]
    try:
        gpu_args = encoder_mounts(config)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        # Device availability is local to this encoder. Keep software fallback
        # and other session providers available. This is a pre-exec diagnostic.
        emit_encoder_warning(str(error))
    else:
        at = args.index("--remount-ro")
        args[at:at] = gpu_args
try:
    policy = process_filter()
except (OSError, AttributeError, ImportError):
    record = dict(operation="worker.spawn", action="FailOperation", audit_id=None,
                  warning="Could not isolate the worker process",
                  reason="The required libseccomp process filter is unavailable",
                  outcome="The host will leave this worker inactive.")
    os.write(2, json.dumps(record).encode() + b"\n")
    sys.exit(1)
if approval is not None:
    with socket.socket(fileno=approval) as gate:
        gate.sendall(b"?")
        if gate.recv(1) != b"+":
            sys.exit("broker-only worker approval withdrawn")
os.execv("/usr/bin/bwrap", ["bwrap", "--seccomp", str(policy), *args])
