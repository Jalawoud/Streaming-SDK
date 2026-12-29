# Bubblewrap installs the filter after setup, just before starting the worker.
# Compile for the native syscall ABI with libseccomp rather than hardcoding
# syscall numbers. No worker-provided policy, paths or arguments are consumed.
def process_filter():
    import ctypes as c
    import errno

    sec = c.CDLL("libseccomp.so.2")
    sec.seccomp_init.argtypes = [c.c_uint32]
    sec.seccomp_init.restype = c.c_void_p
    sec.seccomp_syscall_resolve_name.argtypes = [c.c_char_p]
    sec.seccomp_rule_add_array.argtypes = [
        c.c_void_p, c.c_uint32, c.c_int, c.c_uint, c.c_void_p]
    sec.seccomp_export_bpf.argtypes = [c.c_void_p, c.c_int]
    sec.seccomp_release.argtypes = [c.c_void_p]
    sec.seccomp_release.restype = None

    class Comparison(c.Structure):
        _fields_ = [("arg", c.c_uint), ("op", c.c_int),
                    ("mask", c.c_uint64), ("value", c.c_uint64)]

    allow, reject = 0x7fff0000, 0x00050000  # SCMP_ACT_ALLOW, SCMP_ACT_ERRNO
    context = sec.seccomp_init(allow)
    if not context:
        raise OSError("Cannot initialize worker process policy")

    def deny(name, error, comparison=None):
        number = sec.seccomp_syscall_resolve_name(name)
        # Some native ABIs only implement fork through clone.
        if number < -1 and name in (b"fork", b"vfork"):
            return
        check = c.byref(comparison) if comparison is not None else None
        if number < 0 or sec.seccomp_rule_add_array(
                context, reject | error, number, int(check is not None), check):
            raise OSError("Cannot apply worker process policy")

    try:
        deny(b"fork", errno.EPERM)
        deny(b"vfork", errno.EPERM)
        # clone3 takes a pointer, so seccomp cannot inspect its flags.
        # ENOSYS selects libc's clone fallback for ordinary pthreads.
        deny(b"clone3", errno.ENOSYS)
        flags = 1 if os.uname().machine in ("s390", "s390x") else 0
        masked_eq, clone_thread = 7, 0x00010000
        deny(b"clone", errno.EPERM, Comparison(flags, masked_eq, clone_thread, 0))
        # A worker owns only its thread group, staged files and inherited
        # broker sockets. Explicitly withhold process inspection and handle
        # transfer, keyring access and namespace changes even on systems
        # where an unrelated OS policy would already reject them.
        for syscall in (
                b"ptrace", b"process_vm_readv", b"process_vm_writev",
                b"pidfd_getfd", b"kcmp", b"setns", b"unshare",
                b"keyctl", b"add_key", b"request_key",
                b"bpf", b"perf_event_open", b"userfaultfd",
                b"open_by_handle_at", b"name_to_handle_at"):
            deny(syscall, errno.EPERM)
        # Keep worker I/O on the ordinary, filtered system-call path. Libraries
        # with optional asynchronous backends can use their synchronous path.
        for syscall in (b"io_uring_setup", b"io_uring_register", b"io_uring_enter"):
            deny(syscall, errno.ENOSYS)
        fd = os.memfd_create("worker-process-policy")
        if sec.seccomp_export_bpf(context, fd):
            raise OSError("Cannot export worker process policy")
        os.lseek(fd, 0, os.SEEK_SET)
        os.set_inheritable(fd, True)
        return fd
    finally:
        sec.seccomp_release(context)
