import com.vibeshine.streaming.Endpoint
import com.vibeshine.streaming.invoke
import com.vibeshine.streaming.withEndpoint
import java.io.File
import java.util.concurrent.atomic.AtomicInteger

private fun record(method: String, data: ByteArray) {
    System.out.print("$method ${data.size}\n")
    System.out.write(data)
}

fun main(args: Array<String>) {
    val sequence = AtomicInteger()
    val peer = Endpoint.Peer { method, data ->
        record(method, data)
        val reply = File("reply${sequence.getAndIncrement()}").readBytes()
        if (method == "hooks.enter.wrap") {
            record("hooks.next", Endpoint.service("hooks.next", data))
        }
        reply
    }
    withEndpoint(args.first(), File("config").readBytes(), peer) { endpoint ->
        args.drop(1).forEachIndexed { i, method ->
            record(method, endpoint(method, File("request$i").readBytes()))
        }
    }
    System.out.flush()
}
