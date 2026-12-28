package org.streaming.portable.sdk

import java.nio.ByteBuffer

fun main(args: Array<String>) {
    val stream = streamInfo(sessionId = 77, generation = 2, width = 2560, height = 1440, fps = 60) {
        codec(StreamInfo.Codec.HEVC)
        controller(true)
    }
    val request = Request("example.session", 1, "phase", byteArrayOf())
    if (args.size > 1) {
        val warnings = mutableListOf<Outcome>()
        val startup = runCatching { Host.open(args[1]) { warnings.add(it) }.close() }.exceptionOrNull()
        check(startup is SdkException && startup.status == SdkException.Status.INCOMPATIBLE)
        check(warnings.single().auditId == 8702L)
    }
    Host.open(args.first()).use { host ->
        check(host.prepare(stream).value.stickDeadzone == 4096)
        host.event(stream, Phase.CONNECTED)
        check(host.invoke(request).value.single().toInt() == 3)
    }

    var active = false
    var releases = 0
    val controller = plugin {
        onPrepare { info, services ->
            check(info.hasController() && info.codec == StreamInfo.Codec.HEVC)
            val rumble = services?.invoke(request)?.value?.single()?.toInt() ?: 40
            Reply.fulfilled(streamPlan(stickDeadzone = 4096, rumblePercent = rumble, invertRightY = false))
        }
        onEvent { info, phase, services ->
            check(services == null && info.generation == 2L)
            active = phase == Phase.CONNECTED
            Reply.acknowledged()
        }
        onInvoke {
            if (!it.matches("example.session", 1, "phase")) throw SdkException.unsupported()
            Reply.fulfilled(byteArrayOf(if (active) 3 else 0))
        }
        onClose { releases++ }
    }
    controller.withHost { host ->
        val plan = host.prepare(stream) {
            check(it.matches("example.session", 1, "phase"))
            Reply.fulfilled(byteArrayOf(78))
        }.value
        check(plan.rumblePercent == 78 && plan.invertRightY == false && plan.invertLeftY == null)
        check(host.prepare(stream).value.rumblePercent == 40)
        host.event(stream, Phase.CONNECTED)
        check(host.invoke(request).value.single().toInt() == 3)
    }
    check(releases == 1)

    var lease: Media.Plane? = null
    plugin {
        onObserve { _, media ->
            check(media.kind == Media.Kind.OPUS)
            lease = media.getPlane(0)
            check(lease!!.read(1).toInt() == 8)
            Reply.acknowledged()
        }
    }.withHost { host ->
        check(host.capabilities == setOf(Capability.OBSERVE))
        host.observe(stream, Media.opus(1, 2, ByteBuffer.allocateDirect(2).put(1, 8)))
    }
    check(runCatching { lease!!.read(1) }.exceptionOrNull() is IllegalStateException)
}
