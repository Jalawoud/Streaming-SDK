import com.vibeshine.streaming.Endpoint
import com.vibeshine.streaming.invoke
import com.vibeshine.streaming.withEndpoint
import com.vibeshine.streaming.withService
import java.io.File
import java.util.concurrent.atomic.AtomicInteger

@Synchronized
private fun record(method: String, data: ByteArray) {
    System.out.print("$method ${data.size}\n")
    System.out.write(data)
    System.out.flush()
}

fun main(args: Array<String>) {
    val sequence = AtomicInteger()
    val peer = Endpoint.Peer { method, data ->
        record(method, data)
        val reply = File("reply${sequence.getAndIncrement()}").readBytes()
        if (method == "hooks.enter.wrap") {
            record("hooks.next", Endpoint.service("hooks.next", data))
        } else if (method == "portable.prepare") {
            val query = File("portable-service").readBytes()
            if (query.isNotEmpty()) record("portable.invoke", Endpoint.service("portable.invoke", query))
        }
        reply
    }
    val callback = if (System.getenv("STREAMING_TEST_NO_PEER") == null) peer else null
    withEndpoint(args.first(), File("config").readBytes(), callback) { endpoint ->
        Consumer.bind(endpoint)
        val control = System.getenv("STREAMING_TEST_CONTROL_METHOD")
        var ticket = """{"cancellation":true}""".toByteArray()
        val interactive = System.getenv("STREAMING_TEST_INTERACTIVE") != null
        var next = 0
        while (interactive || next < args.size - 1) {
            val i = if (interactive) {
                record("@ready", byteArrayOf())
                System.`in`.read()
            } else next++
            if (i == -1) break
            val method = args[i + 1]
            try {
                val input = File("request$i").readBytes()
                var result = if (method.startsWith("@share.")) {
                    endpoint.withService(method.removePrefix("@share.")) { byteArrayOf() }
                } else if (method == control) {
                    withEndpoint(args.first(), ticket) { it(method, input) }
                } else endpoint(method, input)
                if (method == "prepare_launch") ticket = result
                while (result.isEmpty() && method == System.getenv("STREAMING_TEST_WAIT_METHOD")) {
                    Thread.sleep(1)
                    result = endpoint(method, input)
                }
                record(method, result)
            } catch (failure: Endpoint.Failure) {
                record(method, failure.message.orEmpty().toByteArray())
                record("!error", failure.status.toString().toByteArray())
            }
        }
    }
    System.out.flush()
}
