@file:JvmName("KotlinController")

package example

import org.streaming.portable.sdk.*

fun create(): Plugin {
    var lastPhase: Byte = 0
    return plugin {
        onPrepare { _, _ ->
            Reply.fulfilled(streamPlan(stickDeadzone = 4096, invertRightY = true, rumblePercent = 50))
        }
        onEvent { _, phase, _ ->
            lastPhase = (phase.ordinal + 1).toByte()
            Reply.acknowledged()
        }
        onInvoke { request ->
            if (!request.matches("example.session", 1, "phase")) throw SdkException.unsupported()
            if (request.data.isNotEmpty()) {
                throw SdkException(SdkException.Status.INVALID,
                    "A phase query requires an empty request", "No phase was returned")
            }
            Reply.fulfilled(byteArrayOf(lastPhase))
        }
    }
}
