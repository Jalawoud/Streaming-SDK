import com.vibeshine.streaming.invoke
import com.vibeshine.streaming.withEndpoint
import java.io.File
import java.nio.ByteBuffer

fun main(args: Array<String>) {
    withEndpoint("portable", File("config").readBytes()) { endpoint ->
        val path = args.first().toByteArray()
        val buffer = ByteBuffer.allocateDirect(path.size)
        buffer.put(path)
        buffer.flip()
        endpoint.bindTrustedBuffer("module", "portable.library", buffer)
        for (method in args.drop(1)) {
            System.out.write(endpoint(method, File(method).readBytes()))
            if (method == "load") endpoint.unbind("module")
        }
    }
    System.out.flush()
}
