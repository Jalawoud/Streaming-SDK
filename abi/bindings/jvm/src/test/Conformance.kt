import com.vibeshine.streaming.*
import java.io.File

private fun vectors() {
    val path = System.getenv("STREAMING_VECTORS") ?: return
    var rows = 0
    File(path).forEachLine { line ->
        if (line.isEmpty()) return@forEachLine
        ++rows
        val fields = line.split('\t')
        check(fields.size == 5 && fields.none { it.isEmpty() } && line.all { it <= '\u007f' }) {
            "Invalid vector $rows"
        }
        val (domain, config, method, input, expected) = fields
        withEndpoint(domain, config.toByteArray()) { endpoint ->
            check(endpoint(method, input.toByteArray()).contentEquals(expected.toByteArray())) {
                "Vector $rows failed for $domain.$method"
            }
        }
    }
    check(rows > 0) { "Empty vector file" }
}

fun main(args: Array<String>) {
    if (args.single() == "state") {
        vectors()
        withEndpoint("state") { endpoint ->
            check(endpoint.callJson("files.write", """{"area":"temporary","name":"x","data":[0,255,42]}""") == "null")
            check(runCatching {
                endpoint.callJson("files.read", """{"area":"temporary","name":"../x"}""")
            }.exceptionOrNull() is Endpoint.Failure)
            check(endpoint.callJson("files.read", """{"area":"temporary","name":"x"}""") == "[0,255,42]")
        }
        return
    }
    withEndpoint("bridge", peer = { method, bytes ->
        check(method == "invoke")
        if (bytes.isEmpty()) throw Endpoint.Failure(Endpoint.INVALID, "empty")
        bytes.reversedArray()
    }) { endpoint ->
        val bytes = byteArrayOf(0, -1, 42)
        check(endpoint("echo", bytes).contentEquals(bytes))
        val failure = runCatching { endpoint("invoke") }.exceptionOrNull()
        check(failure is Endpoint.Failure && failure.status == Endpoint.INVALID && failure.message == "empty")
        check(endpoint("invoke", bytes).contentEquals(bytes.reversedArray()))
    }
}
