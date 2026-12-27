import com.vibeshine.streaming.Endpoint;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import static java.nio.charset.StandardCharsets.UTF_8;

/** Java and Kotlin both use direct NIO buffers as packed fixture images. */
public final class Consumer {
    private static void require(boolean success) {
        if (!success) throw new AssertionError("Unexpected HDR response");
    }

    public static final Endpoint.Peer PEER = (method, data) -> {
        if (method.equals("hdr.authorize")) {
            Endpoint.withTrustedNativeView("context", "cuda.context",
                (address, length) -> require(address != 0 && length == 0));
        } else {
            boolean input = method.equals("hdr.produce");
            require(input || method.equals("hdr.release"));
            Endpoint.withTrustedNativeView("frame", "cuda.frame",
                (address, length) -> require(address != 0 && length == 0));
            Endpoint.withTrustedNativeView("stream", "cuda.stream",
                (address, length) -> require(address != 0 && length == 0));
            Endpoint.withTrustedNativeView("image", input ? "cuda.rgba8" : "cuda.rgb10a2",
                (address, length) -> require(address != 0 && length == 1024));
        }
        return "true".getBytes(UTF_8);
    };

    public static ByteBuffer start(Endpoint ep) throws IOException {
        ByteBuffer src = ByteBuffer.allocateDirect(1024);
        ByteBuffer dst = ByteBuffer.allocateDirect(1024);
        src.put(0, (byte) 0x34);
        ep.bindTrustedBuffer("sdr", "cuda.rgba8", src);
        ep.bindTrustedBuffer("pq", "cuda.rgb10a2", dst);
        ep.bindTrustedBuffer("gpu", "cuda.context", ByteBuffer.allocateDirect(1).limit(0));
        ep.bindTrustedBuffer("work", "cuda.frame", ByteBuffer.allocateDirect(1).limit(0));
        String request = Files.readString(Path.of("packed-16.json"));
        require(ep.callJson("open_with_packed_buffers", request).contains("\"packed\":true"));
        ep.unbind("sdr");
        ep.unbind("pq");
        ep.unbind("gpu");
        return dst;
    }

    public static void main(String[] ignored) throws IOException {
        try (Endpoint ep = Endpoint.open("hdr", new byte[0], PEER)) {
            ByteBuffer output = start(ep);
            String frame = Files.readString(Path.of("frame.json"));
            require(ep.callJson("enqueue_with_release", frame).contains("\"pending\":true"));
            ep.unbind("work");
            require(new String(ep.call("is_idle", new byte[0]), UTF_8).equals("true"));
            require(new String(ep.call("retire", new byte[0]), UTF_8).equals("{\"Ok\":null}"));
            System.out.write(output.get(0) & 0xff);
            System.out.flush();
        }
    }
}
