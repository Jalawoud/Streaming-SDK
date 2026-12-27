import com.vibeshine.streaming.Endpoint;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.atomic.AtomicInteger;

public final class Consumer {
    private final String name, kind;
    private final long address, length;

    private Consumer(String name, String kind, long address, long length) {
        this.name = name;
        this.kind = kind;
        this.address = address;
        this.length = length;
    }

    private static native Consumer slot(int index);

    static void bind(Endpoint endpoint) {
        if (System.getenv("STREAMING_TEST_RESOURCES") == null) return;
        System.load(Path.of("libpeer_jni.so").toAbsolutePath().toString());
        Consumer item;
        for (int i = 0; (item = slot(i)) != null; ++i)
            endpoint.bindTrustedNative(item.name, item.kind, item.address, item.length, item);
    }

    private static byte[] read(String path) {
        try {
            return Files.readAllBytes(Path.of(path));
        } catch (IOException ex) {
            throw new UncheckedIOException(ex);
        }
    }

    private static synchronized void record(String method, byte[] data) {
        System.out.print(method + " " + data.length + "\n");
        System.out.write(data, 0, data.length);
        System.out.flush();
    }

    public static void main(String[] args) throws InterruptedException, IOException {
        var sequence = new AtomicInteger();
        Endpoint.Peer peer = (method, data) -> {
            record(method, data);
            byte[] reply = read("reply" + sequence.getAndIncrement());
            if (method.equals("hooks.enter.wrap")) {
                record("hooks.next", Endpoint.service("hooks.next", data));
            } else if (method.equals("portable.prepare")) {
                byte[] query = read("portable-service");
                if (query.length > 0) record("portable.invoke", Endpoint.service("portable.invoke", query));
            }
            return reply;
        };
        if (System.getenv("STREAMING_TEST_NO_PEER") != null) peer = null;
        try (Endpoint endpoint = Endpoint.open(args[0], read("config"), peer)) {
            bind(endpoint);
            String control = System.getenv("STREAMING_TEST_CONTROL_METHOD");
            byte[] ticket = "{\"cancellation\":true}".getBytes(StandardCharsets.US_ASCII);
            boolean interactive = System.getenv("STREAMING_TEST_INTERACTIVE") != null;
            for (int i = 1; interactive || i < args.length; ++i) {
                if (interactive) {
                    record("@ready", new byte[0]);
                    int index = System.in.read();
                    if (index == -1) break;
                    i = index + 1;
                }
                try {
                    byte[] input = read("request" + (i - 1));
                    if (args[i].startsWith("@share.")) {
                        endpoint.share(args[i].substring("@share.".length())).close();
                        record(args[i], new byte[0]);
                        continue;
                    }
                    if (args[i].equals(control)) {
                        try (Endpoint controller = Endpoint.open(args[0], ticket, null)) {
                            record(args[i], controller.call(args[i], input));
                        }
                        continue;
                    }
                    byte[] result = endpoint.call(args[i], input);
                    if (args[i].equals("prepare_launch")) ticket = result;
                    while (result.length == 0 && args[i].equals(System.getenv("STREAMING_TEST_WAIT_METHOD"))) {
                        Thread.sleep(1);
                        result = endpoint.call(args[i], input);
                    }
                    record(args[i], result);
                } catch (Endpoint.Failure failure) {
                    record(args[i], failure.getMessage().getBytes(StandardCharsets.UTF_8));
                    record("!error", Integer.toString(failure.status).getBytes(StandardCharsets.US_ASCII));
                }
            }
        }
        System.out.flush();
    }
}
