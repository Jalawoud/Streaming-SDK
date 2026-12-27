package com.vibeshine.streaming;

import java.io.Closeable;
import java.nio.charset.StandardCharsets;
import java.util.Objects;

/** One thread-confined Streaming SDK endpoint. Close it on the opening thread. */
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
    }

    // The native side holds this adapter by global reference while registered.
    // Keep it separate from Endpoint to avoid exposing its handle to workers.
    private static final class Adapter {
        private final Peer peer;
        Adapter(Peer peer) { this.peer = peer; }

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

    private final Thread owner = Thread.currentThread();
    private long handle;
    private boolean busy;

    private Endpoint(String domain, byte[] config, Peer peer) {
        byte[][] diagnostic = new byte[1][];
        long[] opened = new long[1];
        int status = openNative(utf8(domain), Objects.requireNonNull(config),
                peer == null ? null : new Adapter(peer), opened, diagnostic);
        check(status, diagnostic[0]);
        handle = opened[0];
    }

    public static Endpoint open(String domain) {
        return open(domain, new byte[0], null);
    }

    public static Endpoint open(String domain, byte[] config, Peer peer) {
        return new Endpoint(domain, config, peer);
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

    public byte[] call(String method, byte[] input) {
        checkOwner();
        if (handle == 0) throw new IllegalStateException("Endpoint closed");
        busy = true;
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
            if (status != BUSY) handle = 0;
            check(status, null);
        } finally {
            busy = false;
        }
    }

    public static native int version();
    private static native int openNative(byte[] domain, byte[] config, Adapter peer, long[] out, byte[][] error);
    private static native int callNative(long handle, byte[] method, byte[] input, byte[][] output);
    private static native int closeNative(long handle);
}
