import com.vibeshine.streaming.*
import java.io.File
import java.util.concurrent.atomic.AtomicInteger

private fun payload(field: String): ByteArray = when {
    field == "@empty" -> byteArrayOf()
    field.startsWith("@hex:") -> field.drop(5).chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    else -> field.toByteArray()
}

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
            check(endpoint(method, payload(input)).contentEquals(payload(expected))) {
                "Vector $rows failed for $domain.$method"
            }
        }
    }
    check(rows > 0) { "Empty vector file" }
}

private fun resources() {
    val bytes = byteArrayOf(1, -1, 0)
    withEndpoint(StreamingCatalog.DOMAIN_BRIDGE, peer = { method, input ->
        val copy = Endpoint.viewBytes("payload")
        check(input.contentEquals(copy))
        Endpoint.withTrustedNativeView("payload", "bytes") { address, length ->
            check(address != 0L && length == input.size.toLong())
        }
        check(runCatching {
            Endpoint.withTrustedNativeView("payload", "image") { _, _ -> }
        }.exceptionOrNull() is Endpoint.Failure)
        check(runCatching { Endpoint.service("unknown", bytes) }.exceptionOrNull() is Endpoint.Failure)
        if (input.isEmpty()) throw Endpoint.Failure(Endpoint.INVALID, "no data")
        if (method == "scoped") Endpoint.service("echo", copy) else copy
    }) { endpoint ->
        endpoint.bindBytes("blob", bytes)
        check(endpoint.callJson("resource", "blob") == "3")
        endpoint.bindBytes("blob", byteArrayOf(1))
        check(endpoint.callJson("resource", "blob") == "1")
        val direct = java.nio.ByteBuffer.allocateDirect(2)
        endpoint.bindTrustedBuffer("blob", "bytes", direct)
        check(runCatching { endpoint.bindTrustedBuffer("blob", "bad kind", direct) }
            .exceptionOrNull() is Endpoint.Failure)
        check(endpoint.callJson("resource", "blob") == "2")
        endpoint.unbind("blob")
        check(runCatching { endpoint.callJson("resource", "blob") }.exceptionOrNull() is Endpoint.Failure)
        check(endpoint("borrow", bytes).contentEquals(bytes))
        check(runCatching { endpoint("scoped") }.exceptionOrNull() is Endpoint.Failure)
        check(endpoint("scoped", bytes).contentEquals(bytes))
        check(runCatching { Endpoint.service("echo", bytes) }.exceptionOrNull() is Endpoint.Failure)
        check(runCatching { Endpoint.viewBytes("payload") }.exceptionOrNull() is Endpoint.Failure)
    }
}

private fun releases() {
    val released = AtomicInteger()
    val direct = java.nio.ByteBuffer.allocateDirect(2)
    withEndpoint("bridge") { endpoint ->
        endpoint.bindTrustedBuffer("blob", "bytes", direct) { released.incrementAndGet() }
        val rejected = runCatching {
            endpoint.bindTrustedNative("blob", "bytes", 0L, 2L, direct) { released.incrementAndGet() }
        }.exceptionOrNull()
        check(rejected is Endpoint.Failure && rejected.status == Endpoint.INVALID)
        check(released.get() == 0)
        endpoint.bindBytes("blob", byteArrayOf(1))
        check(released.get() == 1)
        endpoint.bindTrustedBuffer("blob", "bytes", direct) { released.incrementAndGet() }
    }
    check(released.get() == 2)

    val peer = object : Endpoint.Peer {
        override fun invoke(method: String, input: ByteArray) = input
        override fun released() { released.incrementAndGet() }
    }
    withEndpoint("bridge", peer = peer) { source ->
        source.withService("store") { store ->
            withSharedEndpoint("bridge", store, peer = peer) { check(released.get() == 2) }
            check(released.get() == 3)
        }
    }
    check(released.get() == 4)
}

private fun services() {
    val bytes = byteArrayOf(0, -1, 5)
    val tokens = Array(66) { withEndpoint("bridge") { it.share("runtime") } }
    try {
        check(runCatching { withSharedEndpoint("bridge", *tokens) {} }
            .exceptionOrNull() is Endpoint.Failure)
        withSharedEndpoint("bridge", *tokens.copyOfRange(0, 65)) {
            check(it("echo", bytes).contentEquals(bytes))
        }
    } finally {
        tokens.forEach { it.close() }
    }
    val shared = withEndpoint("bridge") { source ->
        check(runCatching { source.share("unknown") }.exceptionOrNull() is Endpoint.Failure)
        source.withService("store") { capability ->
            withSharedEndpoint("bridge", capability) { other ->
                source("set", bytes)
                check(other("get").contentEquals(bytes))
                other("set", bytes.reversedArray())
                check(source("get").contentEquals(bytes.reversedArray()))
            }
        }
        source.share("store")
    }
    val result = java.util.concurrent.FutureTask {
        withSharedEndpoint("bridge", shared) { endpoint ->
            shared.close()
            endpoint("get")
        }
    }
    Thread(result).start()
    check(result.get().contentEquals(bytes.reversedArray()))
    withSharedEndpoint("bridge") { check(it("get").isEmpty()) }
}

private fun virtualThreads() {
    val start = try {
        Thread::class.java.getMethod("startVirtualThread", Runnable::class.java)
    } catch (unavailable: NoSuchMethodException) {
        return
    }
    withEndpoint("bridge") { source ->
        source.withService("store") { service ->
            val task = java.util.concurrent.FutureTask {
                val failure = runCatching { withSharedEndpoint("bridge", service) {} }.exceptionOrNull()
                check(failure is IllegalStateException && failure.message.orEmpty().contains("platform thread"))
            }
            start.invoke(null, task)
            task.get()
            withSharedEndpoint("bridge", service) { check(it("get").isEmpty()) }
        }
    }
}

private fun presentation() {
    var escaped: (() -> Int)? = null
    var calls = 0
    val sink = { ++calls; Endpoint.PRESENT_ACCEPTED }
    check(presentFrame({ next ->
        escaped = next
        check(next() == Endpoint.PRESENT_ACCEPTED)
        next()
    }, sink) == Endpoint.PRESENT_USED)
    check(escaped!!() == Endpoint.PRESENT_INVALID)
    check(presentFrame({ Endpoint.PRESENT_SKIPPED }, sink) == Endpoint.PRESENT_SKIPPED)
    check(calls == 1)
    check(presentFrame({ it() }) { -52 } == -52)
    check(presentFrame({ error("hook") }, sink) == Endpoint.PRESENT_FAILED)
    check(presentFrame({ it() }) { error("sink") } == Endpoint.PRESENT_FAILED)
    check(presentFrame({ it() }, sink) == Endpoint.PRESENT_ACCEPTED)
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
    virtualThreads()
    resources()
    releases()
    services()
    presentation()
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
