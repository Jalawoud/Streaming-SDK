import com.vibeshine.streaming.Endpoint;
import com.vibeshine.streaming.StreamingCatalog;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.Arrays;
import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.concurrent.FutureTask;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

public final class Conformance {
    static void expect(int status, Runnable operation) {
        try {
            operation.run();
            throw new AssertionError("Expected failure");
        } catch (Endpoint.Failure failure) {
            assert failure.status == status : failure;
            assert !failure.getMessage().isEmpty();
        }
    }

    static void resources() {
        byte[] data = {1, 0, -1};
        Endpoint.Peer peer = (method, input) -> {
            byte[] copy = Endpoint.viewBytes("payload");
            assert Arrays.equals(copy, input);
            Endpoint.withTrustedNativeView("payload", "bytes", (address, length) -> {
                assert address != 0 && length == input.length;
            });
            expect(Endpoint.UNSUPPORTED, () ->
                    Endpoint.withTrustedNativeView("payload", "image", (a, l) -> {}));
            expect(Endpoint.UNSUPPORTED, () -> Endpoint.service("unknown", data));
            if (input.length == 0) throw new Endpoint.Failure(Endpoint.FAILED, "empty");
            if (method.equals("borrow")) {
                expect(Endpoint.UNSUPPORTED, () -> Endpoint.service("echo", data));
                return copy;
            }
            assert method.equals("scoped");
            return Endpoint.service("echo", input);
        };
        try (Endpoint endpoint = Endpoint.open(StreamingCatalog.DOMAIN_BRIDGE, new byte[0], peer)) {
            endpoint.bindBytes("blob", data);
            assert endpoint.callJson("resource", "blob").equals("3");
            endpoint.bindBytes("blob", new byte[0]);
            assert endpoint.callJson("resource", "blob").equals("0");
            ByteBuffer direct = ByteBuffer.allocateDirect(8);
            direct.position(2);
            endpoint.bindTrustedBuffer("blob", "bytes", direct);
            expect(Endpoint.INVALID, () -> endpoint.bindTrustedBuffer("blob", "bad kind", direct));
            expect(Endpoint.INVALID, () -> endpoint.bindTrustedNative("blob", "bytes", 0, 1, direct));
            assert endpoint.callJson("resource", "blob").equals("6");
            endpoint.unbind("blob");
            expect(Endpoint.INVALID, () -> endpoint.callJson("resource", "blob"));
            assert Arrays.equals(endpoint.call("borrow", data), data);
            expect(Endpoint.FAILED, () -> endpoint.call("scoped", new byte[0]));
            assert Arrays.equals(endpoint.call("scoped", data), data);
            expect(Endpoint.UNSUPPORTED, () -> Endpoint.viewBytes("payload"));
            expect(Endpoint.UNSUPPORTED, () -> Endpoint.service("echo", data));
        }
    }

    static void releases() {
        AtomicInteger released = new AtomicInteger();
        Runnable notify = released::incrementAndGet;
        ByteBuffer direct = ByteBuffer.allocateDirect(4);
        try (Endpoint endpoint = Endpoint.open("bridge")) {
            endpoint.bindTrustedBuffer("first", "bytes", direct, () -> {
                released.incrementAndGet();
                throw new Error("contained by JNI");
            });
            expect(Endpoint.INVALID, () -> endpoint.bindTrustedBuffer("first", "bad kind", direct, notify));
            expect(Endpoint.INVALID, () -> endpoint.bindTrustedNative("first", "bytes", 0, 1, direct, notify));
            assert released.get() == 0;
            assert endpoint.callJson("resource", "first").equals("4");
            endpoint.bindTrustedBuffer("first", "bytes", direct, notify);
            assert released.get() == 1;
            endpoint.unbind("first");
            endpoint.unbind("first");
            assert released.get() == 2;
            endpoint.bindTrustedBuffer("last", "bytes", direct, notify);
            assert released.get() == 2;
        }
        assert released.get() == 3;

        // A provider can outlive the slot. The callback follows the final native pin.
        try (Endpoint endpoint = Endpoint.open("diagnostics")) {
            direct.limit(0);
            endpoint.bindTrustedBuffer("backend", "provider.owner", direct, notify);
            endpoint.callJson("lifecycle.pin_owner", "\"backend\"");
            endpoint.unbind("backend");
            assert released.get() == 3;
            endpoint.callJson("lifecycle.drop_owner", "\"backend\"");
            assert released.get() == 4;
        }
        assert released.get() == 4;
    }

    static void peerReleases() throws Exception {
        byte[] empty = new byte[0];
        AtomicInteger releases = new AtomicInteger();
        AtomicReference<Thread> lastThread = new AtomicReference<>();
        Endpoint.Peer peer = new Endpoint.Peer() {
            @Override public byte[] invoke(String method, byte[] input) { return input; }
            @Override public void released() {
                lastThread.set(Thread.currentThread());
                releases.incrementAndGet();
                throw new Error("contained by JNI");
            }
        };
        try (Endpoint endpoint = Endpoint.open("bridge", empty, peer)) {
            assert endpoint.call("invoke", empty).length == 0;
            assert releases.get() == 0;
        }
        assert releases.get() == 1;
        // Domain lookup fails after the SDK retained the peer.
        expect(Endpoint.UNSUPPORTED, () -> Endpoint.open("unknown", empty, peer));
        assert releases.get() == 2;
        try (Endpoint source = Endpoint.open("bridge");
                Endpoint.Shared gate = source.share("runtime");
                Endpoint.Shared control = source.share("runtime_control");
                Endpoint sink = Endpoint.openShared("bridge", empty, peer, gate)) {
            // A duplicate runtime fails validation before retain.
            expect(Endpoint.INVALID, () -> Endpoint.openShared("bridge", empty, peer, gate, gate));
            assert releases.get() == 2;
            FutureTask<Void> retire = new FutureTask<>(() -> {
                try (Endpoint worker = Endpoint.openShared("bridge", empty, null, control)) {
                    worker.call("runtime.retire", empty);
                }
                return null;
            });
            Thread thread = new Thread(retire);
            thread.start();
            retire.get();
            assert releases.get() == 3 && lastThread.get() == thread;
            expect(Endpoint.FAILED, () -> sink.call("invoke", empty));
        }
        assert releases.get() == 3;
    }

    static void services() throws Exception {
        byte[] empty = new byte[0], data = {0, -1, 42};
        Endpoint.Shared[] tokens = new Endpoint.Shared[66];
        try {
            for (int i = 0; i < tokens.length; ++i) {
                try (Endpoint root = Endpoint.open("bridge")) {
                    tokens[i] = root.share("runtime");
                }
            }
            expect(Endpoint.INVALID, () -> Endpoint.openShared("bridge", empty, null, tokens));
            try (Endpoint full = Endpoint.openShared("bridge", empty, null, Arrays.copyOf(tokens, 65))) {
                assert Arrays.equals(full.call("echo", data), data);
            }
        } finally {
            for (Endpoint.Shared token : tokens) if (token != null) token.close();
        }
        Endpoint.Shared shared;
        try (Endpoint source = Endpoint.open("bridge")) {
            expect(Endpoint.UNSUPPORTED, () -> source.share("unknown"));
            source.call("set", data);
            shared = source.share("store");
            expect(Endpoint.INVALID, () -> Endpoint.openShared("bridge", empty, null, shared, shared));
            try (Endpoint dest = Endpoint.openShared("bridge", empty, null, shared);
                    Endpoint standalone = Endpoint.openShared("bridge", empty, null)) {
                assert Arrays.equals(dest.call("get", empty), data);
                dest.call("set", new byte[]{3, 2, 1});
                assert Arrays.equals(source.call("get", empty), new byte[]{3, 2, 1});
                assert standalone.call("get", empty).length == 0;
            }
        }
        FutureTask<byte[]> reopened = new FutureTask<>(() -> {
            try (Endpoint dest = Endpoint.openShared("bridge", empty, (m, b) -> b, shared)) {
                shared.close();
                assert Arrays.equals(dest.call("invoke", data), data);
                return dest.call("get", empty);
            }
        });
        new Thread(reopened).start();
        assert Arrays.equals(reopened.get(), new byte[]{3, 2, 1});
        shared.close();
        try {
            Endpoint.openShared("bridge", empty, null, shared);
            throw new AssertionError("Expected closed service");
        } catch (IllegalStateException expected) {
            assert expected.getMessage().contains("closed");
        }
    }

    static void presentation() {
        int[] submitted = {0};
        Endpoint.Submission[] escaped = new Endpoint.Submission[1];
        Endpoint.Submission downstream = () -> {
            ++submitted[0];
            return Endpoint.PRESENT_ACCEPTED;
        };
        int status = Endpoint.present(next -> {
            escaped[0] = next;
            FutureTask<Integer> foreign = new FutureTask<>(next::submit);
            new Thread(foreign).start();
            try {
                assert foreign.get() == Endpoint.PRESENT_INVALID;
            } catch (Exception error) {
                throw new AssertionError(error);
            }
            assert next.submit() == Endpoint.PRESENT_ACCEPTED;
            return next.submit();
        }, downstream);
        assert status == Endpoint.PRESENT_USED && submitted[0] == 1;
        assert escaped[0].submit() == Endpoint.PRESENT_INVALID;
        assert Endpoint.present(next -> escaped[0].submit(), downstream) == Endpoint.PRESENT_INVALID;
        assert Endpoint.present(next -> Endpoint.PRESENT_SKIPPED, downstream) == Endpoint.PRESENT_SKIPPED;
        assert submitted[0] == 1;
        assert Endpoint.present(next -> 3, downstream) == Endpoint.PRESENT_INVALID;
        assert Endpoint.present(Endpoint.Submission::submit, () -> -47) == -47;
        assert Endpoint.present(next -> { throw new Error(); }, downstream) == Endpoint.PRESENT_FAILED;
        assert Endpoint.present(Endpoint.Submission::submit, () -> { throw new RuntimeException(); })
                == Endpoint.PRESENT_FAILED;
        assert Endpoint.present(Endpoint.Submission::submit, downstream) == Endpoint.PRESENT_ACCEPTED;
    }

    static void virtualThreads() throws Exception {
        java.lang.reflect.Method start;
        try {
            start = Thread.class.getMethod("startVirtualThread", Runnable.class);
        } catch (NoSuchMethodException unavailable) {
            return;
        }
        FutureTask<Void> task = new FutureTask<>(() -> {
            try {
                Endpoint.open("bridge").close();
                throw new AssertionError("Opened endpoint on a virtual thread");
            } catch (IllegalStateException expected) {
                assert expected.getMessage().contains("platform thread");
            }
            return null;
        });
        start.invoke(null, task);
        task.get();
    }

    static void bridge() throws Exception {
        virtualThreads();
        resources();
        releases();
        peerReleases();
        services();
        presentation();
        byte[] empty = new byte[0];
        byte[] data = {0, -1, 42};
        Endpoint[] active = new Endpoint[1];
        Endpoint.Peer peer = (method, bytes) -> {
            assert method.equals("invoke");
            if (bytes.length == 0) throw new Endpoint.Failure(Endpoint.INVALID, "bad \u0000 🖥");
            if (bytes.length == 1) throw new IllegalStateException("private");
            expect(Endpoint.BUSY, active[0]::close);
            expect(Endpoint.BUSY, () -> active[0].call("echo", empty));
            bytes[0]++;
            return bytes;
        };
        expect(Endpoint.UNSUPPORTED, () -> Endpoint.open("unknown", empty, peer));
        try (Endpoint endpoint = Endpoint.open("bridge", empty, peer)) {
            active[0] = endpoint;
            FutureTask<Boolean> wrongThread = new FutureTask<>(() -> {
                try { active[0].close(); } catch (IllegalStateException ok) { return true; }
                return false;
            });
            new Thread(wrongThread).start();
            assert wrongThread.get();
            assert endpoint.call("echo", empty).length == 0;
            assert Arrays.equals(endpoint.call("echo", data), data);
            expect(Endpoint.UNSUPPORTED, () -> endpoint.call("echo\u0000", data));
            try {
                endpoint.call("invoke", empty);
                throw new AssertionError("Expected peer failure");
            } catch (Endpoint.Failure failure) {
                assert failure.status == Endpoint.INVALID;
                assert failure.getMessage().equals("bad \u0000 🖥");
            }
            expect(Endpoint.FAILED, () -> endpoint.call("invoke", new byte[1]));
            for (int i = 0; i < 128; ++i) {
                assert Arrays.equals(endpoint.call("invoke", data), new byte[]{1, -1, 42});
            }
            assert data[0] == 0;
        }
        active[0].close();
        try {
            active[0].call("echo", data);
            throw new AssertionError("Use after close");
        } catch (IllegalStateException expected) {
            assert expected.getMessage().contains("closed");
        }
    }

    static byte[] payload(String field) {
        if (field.equals("@empty")) return new byte[0];
        if (!field.startsWith("@hex:")) return field.getBytes(UTF_8);
        int n = field.length() - 5;
        if (n == 0 || n % 2 != 0) throw new IllegalArgumentException("Invalid hex length");
        byte[] raw = new byte[n/2];
        for (int i = 0; i < raw.length; ++i) {
            int offset = 5 + 2*i;
            raw[i] = (byte) Integer.parseInt(field.substring(offset, offset + 2), 16);
        }
        return raw;
    }

    static void vectors() throws Exception {
        String path = System.getenv("STREAMING_VECTORS");
        if (path == null) return;
        int rows = 0;
        for (String line : Files.readAllLines(Paths.get(path), UTF_8)) {
            if (line.isEmpty()) continue;
            ++rows;
            String[] fields = line.split("\t", -1);
            if (fields.length != 5 || Arrays.stream(fields).anyMatch(String::isEmpty)
                    || line.chars().anyMatch(c -> c > 127)) {
                throw new AssertionError("Invalid vector " + rows);
            }
            try (Endpoint endpoint = Endpoint.open(fields[0], fields[1].getBytes(UTF_8), null)) {
                byte[] output = endpoint.call(fields[2], payload(fields[3]));
                if (!Arrays.equals(output, payload(fields[4]))) {
                    throw new AssertionError("Vector " + rows + " failed for " + fields[0] + "." + fields[2]);
                }
            }
        }
        if (rows == 0) throw new AssertionError("Empty vector file");
    }

    static void state() throws Exception {
        vectors();
        try (Endpoint endpoint = Endpoint.open("state")) {
            assert endpoint.callJson("files.write",
                    "{\"area\":\"temporary\",\"name\":\"x\",\"data\":[0,255,42]}").equals("null");
            try {
                endpoint.callJson("files.read", "{\"area\":\"temporary\",\"name\":\"../x\"}");
                throw new AssertionError("Expected invalid path rejection");
            } catch (Endpoint.Failure failure) {
                assert !failure.getMessage().isEmpty();
            }
            assert endpoint.callJson("files.read", "{\"area\":\"temporary\",\"name\":\"x\"}").equals("[0,255,42]");
        }
    }

    public static void main(String[] args) throws Exception {
        assert Endpoint.version() == 1;
        if (args[0].equals("state")) state(); else bridge();
    }
}
