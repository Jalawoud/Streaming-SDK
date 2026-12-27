package com.vibeshine.streaming;

import java.io.Closeable;
import java.nio.charset.StandardCharsets;
import java.util.Objects;

/** Open, use and close an endpoint on a single Java platform thread. */
public final class Endpoint implements Closeable {
    public static final int INVALID = 1, FAILED = 2, UNSUPPORTED = 3, BUSY = 4, PANIC = 5;

    static {
        System.loadLibrary("streaming_jni");
        if (version() != 1) throw new UnsatisfiedLinkError("Expected Streaming SDK ABI 1");
    }

    /** A nonzero C status, preserving the endpoint's UTF-8 diagnostic. */
    public static final class Failure extends RuntimeException {
        private static final long serialVersionUID = 1L;
        public final int status;
        public Failure(int status, String diagnostic) {
            super(Objects.requireNonNull(diagnostic));
            if (status == 0) throw new IllegalArgumentException("Failure requires nonzero status");
            this.status = status;
        }
    }

    /** May be invoked concurrently on native threads. Throw Failure to report an SDK error. */
    @FunctionalInterface
    public interface Peer {
        byte[] invoke(String method, byte[] input);

        /**
         * Called once per retained registration at its final native release, on any
         * thread. This may happen before open returns or after close. Do not throw.
         */
        default void released() {}
    }

    // The native side holds this adapter by global reference while registered.
    // Keep it separate from Endpoint to avoid exposing its handle to workers.
    private static final class Adapter {
        private final Peer peer;
        Adapter(Peer peer) { this.peer = peer; }

        @SuppressWarnings("unused") // JNI callback
        private void released() { peer.released(); }

        @SuppressWarnings("unused") // JNI callback
        private byte[] dispatch(byte[] method, byte[] input, int[] status) {
            try {
                return Objects.requireNonNull(peer.invoke(new String(method, StandardCharsets.UTF_8), input));
            } catch (Failure error) {
                status[0] = error.status;
                return error.getMessage().getBytes(StandardCharsets.UTF_8);
            }
        }
    }

    // A virtual thread can keep its Java identity while changing native carriers.
    // Keep Java 8 and Android linkage by checking the newer API only at open.
    private static Thread platformThread() {
        Thread thread = Thread.currentThread();
        try {
            if (Boolean.TRUE.equals(Thread.class.getMethod("isVirtual").invoke(thread))) {
                throw new IllegalStateException("Opening an endpoint requires a platform thread");
            }
        } catch (NoSuchMethodException unavailable) {
            // This runtime predates virtual threads.
        } catch (IllegalAccessException | java.lang.reflect.InvocationTargetException error) {
            throw new IllegalStateException("Cannot verify endpoint thread", error);
        }
        return thread;
    }

    private final Thread owner = platformThread();
    private long handle;
    private boolean busy;

    private Endpoint(String domain, byte[] config, Peer peer, long[] services) {
        byte[][] diagnostic = new byte[1][];
        long[] opened = new long[1];
        int status = openNative(utf8(domain), Objects.requireNonNull(config),
                peer == null ? null : new Adapter(peer), services, opened, diagnostic);
        check(status, diagnostic[0]);
        handle = opened[0];
    }

    public static Endpoint open(String domain) {
        return open(domain, new byte[0], null);
    }

    public static Endpoint open(String domain, byte[] config, Peer peer) {
        return new Endpoint(domain, config, peer, null);
    }

    private static byte[] utf8(String name) {
        byte[] bytes = name.getBytes(StandardCharsets.UTF_8);
        if (!name.equals(new String(bytes, StandardCharsets.UTF_8))) {
            throw new IllegalArgumentException("Invalid Unicode name");
        }
        return bytes;
    }

    private static void check(int status, byte[] diagnostic) {
        if (status != 0) throw new Failure(status, diagnostic == null
                ? "Streaming SDK error " + status : new String(diagnostic, StandardCharsets.UTF_8));
    }

    private void checkOwner() {
        if (Thread.currentThread() != owner) throw new IllegalStateException("Wrong endpoint thread");
        if (busy) throw new Failure(BUSY, "Endpoint is already in use");
    }

    private void begin() {
        checkOwner();
        if (handle == 0) throw new IllegalStateException("Endpoint closed");
        busy = true;
    }

    public byte[] call(String method, byte[] input) {
        begin();
        try {
            byte[][] output = new byte[1][];
            int status = callNative(handle, utf8(method), Objects.requireNonNull(input), output);
            check(status, output[0]);
            return Objects.requireNonNull(output[0], "SDK returned no output");
        } finally {
            busy = false;
        }
    }

    /** Convenience for methods whose request and reply are both JSON. */
    public String callJson(String method, String json) {
        return new String(call(method, utf8(json)), StandardCharsets.UTF_8);
    }

    @Override public void close() {
        checkOwner();
        if (handle == 0) return;
        busy = true;
        try {
            int status = closeNative(handle);
            if (status == 0 || status == PANIC) handle = 0;
            check(status, null);
        } finally {
            busy = false;
        }
    }

    /** A transferable capability. Close after the last open that needs it. */
    public static final class Shared implements Closeable {
        private long service;
        private int opening;
        private boolean closed;

        private Shared() {}

        private synchronized long acquire() {
            if (closed) throw new IllegalStateException("Shared capability closed");
            ++opening;
            return service;
        }

        // No locks are held over native callbacks, including the final release.
        private void finish(boolean close) {
            long release;
            synchronized (this) {
                if (close) closed = true;
                else --opening;
                if (!closed || opening != 0 || service == 0) return;
                release = service;
                service = 0;
            }
            releaseSharedNative(release);
        }

        @Override public void close() { finish(true); }
    }

    public Shared share(String name) {
        begin();
        try {
            Shared shared = new Shared();
            long[] out = new long[1];
            byte[][] error = new byte[1][];
            int status = shareNative(handle, utf8(name), out, error);
            check(status, error[0]);
            shared.service = out[0];
            return shared;
        } finally {
            busy = false;
        }
    }

    /** Each open has its own thread confinement even if its services are shared. */
    public static Endpoint openShared(String domain, byte[] config, Peer peer, Shared... capabilities) {
        if (capabilities.length > 65) throw new Failure(INVALID, "Too many services");
        Shared[] snapshot = capabilities.clone();
        long[] handles = new long[snapshot.length];
        int acquired = 0;
        try {
            while (acquired < snapshot.length) {
                handles[acquired] = snapshot[acquired].acquire();
                ++acquired;
            }
            return new Endpoint(domain, config, peer, handles);
        } finally {
            while (acquired > 0) snapshot[--acquired].finish(false);
        }
    }

    /** Install a stable native copy of bytes. The array is never pinned. */
    public void bindBytes(String name, byte[] bytes) {
        bind(name, "bytes", Objects.requireNonNull(bytes), 0, 0, null, null);
    }

    /**
     * Trusted native integrations only. The strong reference to owner must keep the
     * entire typed resource live, synchronized and immutable as required by the
     * domain, even across close. Never pass an address from a request.
     */
    public void bindTrustedNative(String name, String kind, long address, long length, Object owner) {
        bindTrustedNative(name, kind, address, length, owner, null);
    }

    /**
     * As above, with optional notification when the SDK releases this registration's
     * last pin. The owner stays reachable through the callback. It may run on any
     * thread, even after close. Do not throw or reenter the endpoint. A rejected
     * binding that the SDK never retained does not trigger the callback.
     */
    public void bindTrustedNative(String name, String kind, long address, long length,
                                  Object owner, Runnable onRelease) {
        bind(name, Objects.requireNonNull(kind), null, address, length, Objects.requireNonNull(owner), onRelease);
    }

    /** Bind a trusted direct buffer's remaining range. Do not mutate or free it while bound. */
    public void bindTrustedBuffer(String name, String kind, java.nio.ByteBuffer buffer) {
        bindTrustedBuffer(name, kind, buffer, null);
    }

    /** As above, with the same final release notification as bindTrustedNative. */
    public void bindTrustedBuffer(String name, String kind, java.nio.ByteBuffer buffer, Runnable onRelease) {
        if (!buffer.isDirect()) throw new IllegalArgumentException("Expected a direct buffer");
        java.nio.ByteBuffer slice = buffer.slice();
        bindTrustedNative(name, kind, bufferAddressNative(slice), slice.remaining(), slice, onRelease);
    }

    public void unbind(String name) {
        bind(name, null, null, 0, 0, null, null);
    }

    private void bind(String name, String kind, byte[] bytes, long address, long length,
                      Object resource, Runnable onRelease) {
        begin();
        try {
            byte[][] error = new byte[1][];
            byte[] slot = utf8(name);
            byte[] type = kind == null ? null : utf8(kind);
            int status = onRelease == null
                    ? bindNative(handle, slot, type, bytes, address, length, resource, error)
                    : bindOwnedNative(handle, slot, type, address, length, resource, onRelease, error);
            check(status, error[0]);
        } finally {
            busy = false;
        }
    }

    /** Copy the current callback's named bytes. The result survives callback return. */
    public static byte[] viewBytes(String name) {
        byte[][] output = new byte[1][];
        check(viewNative(utf8(name), utf8("bytes"), output, null), null);
        return output[0];
    }

    @FunctionalInterface
    public interface TrustedView {
        /** Finish all access here. Never retain, rebind, close or transfer this address. */
        void inspect(long address, long length);
    }

    /** Trusted native integrations only. Borrow one view during the current peer invocation. */
    public static void withTrustedNativeView(String name, String kind, TrustedView visitor) {
        Objects.requireNonNull(visitor);
        long[] view = new long[2];
        check(viewNative(utf8(name), utf8(kind), null, view), null);
        visitor.inspect(view[0], view[1]);
    }

    /** Invoke a callback-scoped service, if the current peer was granted one. */
    public static byte[] service(String method, byte[] input) {
        byte[][] output = new byte[1][];
        int status = serviceNative(utf8(method), Objects.requireNonNull(input), output);
        check(status, output[0]);
        return output[0];
    }

    public static final int PRESENT_ACCEPTED = 1, PRESENT_SKIPPED = 0,
            PRESENT_FAILED = -1, PRESENT_INVALID = -2, PRESENT_USED = -3, PRESENT_PANIC = -4;

    @FunctionalInterface
    public interface Submission { int submit(); }

    @FunctionalInterface
    public interface PresentHook {
        /** The continuation can be used once, synchronously on the calling thread. */
        int submit(Submission next);
    }

    private static final class Presentation {
        private final PresentHook hook;
        private final Submission downstream;
        Presentation(PresentHook hook, Submission downstream) {
            this.hook = Objects.requireNonNull(hook);
            this.downstream = Objects.requireNonNull(downstream);
        }
        @SuppressWarnings("unused") // JNI callbacks. The continuation holds no native pointer.
        private int intercept() { return hook.submit(() -> nextNative(this)); }
        @SuppressWarnings("unused")
        private int submit() { return downstream.submit(); }
    }

    /** Synchronous C presentation hook. Callback exceptions become PRESENT_FAILED. */
    public static int present(PresentHook hook, Submission downstream) {
        return presentNative(new Presentation(hook, downstream));
    }

    private static native int shareNative(long handle, byte[] name, long[] service, byte[][] error);
    private static native void releaseSharedNative(long service);
    private static native int bindNative(long handle, byte[] name, byte[] kind, byte[] copy,
                                         long address, long length, Object owner, byte[][] error);
    private static native int bindOwnedNative(long handle, byte[] name, byte[] kind, long address,
                                              long length, Object owner, Runnable onRelease, byte[][] error);
    private static native long bufferAddressNative(java.nio.ByteBuffer buffer);
    private static native int viewNative(byte[] name, byte[] kind, byte[][] bytes, long[] addressAndLength);
    private static native int serviceNative(byte[] method, byte[] input, byte[][] output);
    private static native int presentNative(Presentation presentation);
    private static native int nextNative(Presentation presentation);

    public static native int version();
    private static native int openNative(byte[] domain, byte[] config, Adapter peer, long[] services, long[] out, byte[][] error);
    private static native int callNative(long handle, byte[] method, byte[] input, byte[][] output);
    private static native int closeNative(long handle);
}
