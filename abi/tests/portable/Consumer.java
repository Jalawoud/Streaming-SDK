import com.vibeshine.streaming.Endpoint;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

public final class Consumer {
    public static void main(String[] args) throws Exception {
        byte[] config = Files.readAllBytes(Path.of("config"));
        try (Endpoint endpoint = Endpoint.open("portable", config, null)) {
            byte[] path = args[0].getBytes(StandardCharsets.UTF_8);
            ByteBuffer buffer = ByteBuffer.allocateDirect(path.length);
            buffer.put(path).flip();
            endpoint.bindTrustedBuffer("module", "portable.library", buffer);
            for (int i = 1; i < args.length; ++i) {
                String method = args[i];
                System.out.write(endpoint.call(method, Files.readAllBytes(Path.of(method))));
                if (method.equals("load")) endpoint.unbind("module");
            }
        }
        System.out.flush();
    }
}
