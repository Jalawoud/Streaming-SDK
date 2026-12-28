@file:JvmName("Check")

package org.streaming.portable.check

import org.streaming.portable.sdk.*
import java.nio.ByteBuffer

private external fun nativeDeadzone(plugin: Plugin): Int
private external fun nativeSession(path: ByteArray): Boolean

fun main(args: Array<String>) {
    val stream = streamInfo(17, 2, 1920, 1080, 60) { controller(true) }
    var prepared = 0
    var connected = false
    var closed = 0
    val listener = plugin {
        onPrepare { _, services ->
            val request = Request("example.profile", 1, "read", byteArrayOf())
            check(services!!.invoke(request).value.single() == 42.toByte())
            val plan = streamPlan(stickDeadzone = 1024)
            when (++prepared) {
                1 -> Reply.degraded(plan, "", "Missing explanation")
                2 -> Reply.fallback(plan, "Profile unavailable", "Using defaults").withAuditId(51)
                else -> Reply.fulfilled(plan)
            }
        }
        onEvent { info, phase, _ ->
            connected = phase == Phase.CONNECTED && info.generation == 2L
            Reply.acknowledged()
        }
        onClose { closed++ }
    }

    var warnings = 0
    listener.withHost { host ->
        host.onWarning {
            warnings++
            error("The diagnostic sink is unavailable")
        }
        val service = Services { request ->
            check(request.matches("example.profile", 1, "read"))
            Reply.fulfilled(byteArrayOf(42))
        }
        val failure = runCatching { host.prepare(stream, service) }.exceptionOrNull()
        check(failure is SdkException && failure.status == SdkException.Status.CONTRACT)
        val fallback = host.prepare(stream, service)
        check(fallback.outcome.auditId == 51L && fallback.value.stickDeadzone == 1024)
        check(host.prepare(stream, service).outcome.action == Outcome.Action.FULFILLED)
        host.event(stream, Phase.CONNECTED)
    }
    check(warnings == 2 && connected && closed == 1)

    val observer = ByteObserver()
    observer.withHost { host ->
        check(host.capabilities == setOf(Capability.OBSERVE))
        val bytes = ByteBuffer.allocateDirect(3)
        bytes.put(2, 8)
        bytes.position(1)
        host.observe(stream, Media.opus(1, 2, bytes))
        check(observer.seen == 8)
        val expired = runCatching { observer.borrowed.read(1) }.exceptionOrNull()
        check(expired is IllegalStateException)
    }

    System.loadLibrary("check_sdk")
    val managed = plugin {
        onPrepare { info, _ ->
            check(info.sessionId == 17L && info.hasController())
            Reply.fulfilled(streamPlan(stickDeadzone = 4096))
        }
        onClose { closed++ }
    }
    check(nativeDeadzone(managed) == 4096 && closed == 2)

    // Only run this test with the exact check_plugin artifact from this build.
    Host.open(args.first()).use { host ->
        val plan = host.prepare(stream).value
        check(plan.stickDeadzone == 4096 && plan.invertRightY && plan.rumblePercent == 50)
        host.event(stream, Phase.CONNECTED)
        check(nativeSession(args.first().toByteArray()))
        val phase = host.invoke(Request("example.session", 1, "phase", byteArrayOf())).value
        check(phase.single().toInt() == 3)
    }
    if (args.getOrNull(1) == "--hardware") checkHardwareBuffer(stream)
    println("Android managed and C++ hosts and shared C plugin passed")
}
