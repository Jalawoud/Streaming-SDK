import com.vibeshine.streaming.*
import java.io.File

fun main() {
    withEndpoint("hdr", peer = Consumer.PEER) { ep ->
        val output = Consumer.start(ep)
        val pending = ep("enqueue_with_release", File("frame.json").readBytes())
        check(pending.decodeToString() == """{"Ok":{"pending":true}}""")
        ep.unbind("work")
        check(ep("is_idle").decodeToString() == "true")
        check(ep("retire").decodeToString() == """{"Ok":null}""")
        System.out.write(output.get(0).toInt() and 0xff)
        System.out.flush()
    }
}
