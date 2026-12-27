import com.vibeshine.streaming.Endpoint;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.Arrays;
import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.concurrent.FutureTask;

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

    static void bridge() throws Exception {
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
                byte[] output = endpoint.call(fields[2], fields[3].getBytes(UTF_8));
                if (!Arrays.equals(output, fields[4].getBytes(UTF_8))) {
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
