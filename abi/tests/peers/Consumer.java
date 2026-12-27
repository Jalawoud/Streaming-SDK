import com.vibeshine.streaming.Endpoint;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.atomic.AtomicInteger;

public final class Consumer {
    private static byte[] read(String path) {
        try {
            return Files.readAllBytes(Path.of(path));
        } catch (IOException ex) {
            throw new UncheckedIOException(ex);
        }
    }

    private static void record(String method, byte[] data) {
        System.out.print(method + " " + data.length + "\n");
        System.out.write(data, 0, data.length);
    }

    public static void main(String[] args) {
        var sequence = new AtomicInteger();
        Endpoint.Peer peer = (method, data) -> {
            record(method, data);
            byte[] reply = read("reply" + sequence.getAndIncrement());
            if (method.equals("hooks.enter.wrap")) {
                record("hooks.next", Endpoint.service("hooks.next", data));
            }
            return reply;
        };
        try (Endpoint endpoint = Endpoint.open(args[0], read("config"), peer)) {
            for (int i = 1; i < args.length; ++i) {
                record(args[i], endpoint.call(args[i], read("request" + (i - 1))));
            }
        }
        System.out.flush();
    }
}
