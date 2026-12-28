@file:JvmName("Streaming")

package org.streaming.portable.sdk

/** Build a session in Kotlin, for use with either an embedded or a native plugin. */
fun streamInfo(
    sessionId: Long, generation: Long, width: Long, height: Long, fps: Long,
    configure: StreamInfo.Builder.() -> Unit = {}
): StreamInfo = StreamInfo.builder(sessionId, generation, width, height, fps).apply(configure).build()

/** Omit a property to leave the host's existing choice in effect. */
fun streamPlan(
    preferEncoder: String? = null,
    rumblePercent: Int? = null,
    hapticsPercent: Int? = null,
    stickDeadzone: Int? = null,
    invertLeftY: Boolean? = null,
    invertRightY: Boolean? = null
): StreamPlan = StreamPlan.builder().apply {
    preferEncoder?.let(::preferEncoder)
    rumblePercent?.let(::rumblePercent)
    hapticsPercent?.let(::hapticsPercent)
    stickDeadzone?.let(::stickDeadzone)
    invertLeftY?.let(::invertLeftY)
    invertRightY?.let(::invertRightY)
}.build()

/** The optional services object is valid only within its synchronous callback. */
class PluginBuilder internal constructor() {
    private var prepare: ((StreamInfo, Services?) -> Reply<StreamPlan>)? = null
    private var event: ((StreamInfo, Phase, Services?) -> Reply<Void>)? = null
    private var invoke: ((Request) -> Reply<ByteArray>)? = null
    private var observe: ((StreamInfo, Media) -> Reply<Void>)? = null
    private var close: (() -> Unit)? = null

    fun onPrepare(block: (StreamInfo, Services?) -> Reply<StreamPlan>) { prepare = block }
    fun onEvent(block: (StreamInfo, Phase, Services?) -> Reply<Void>) { event = block }
    fun onInvoke(block: (Request) -> Reply<ByteArray>) { invoke = block }
    fun onObserve(block: (StreamInfo, Media) -> Reply<Void>) { observe = block }
    fun onClose(block: () -> Unit) { close = block }

    internal fun build(): Plugin {
        val prepareCallback = prepare
        val eventCallback = event
        val invokeCallback = invoke
        val observeCallback = observe
        val closeCallback = close
        return object : Plugin {
            override fun getCapabilities(): Set<Capability> = buildSet {
                if (prepareCallback != null) add(Capability.PREPARE)
                if (eventCallback != null) add(Capability.EVENT)
                if (invokeCallback != null) add(Capability.INVOKE)
                if (observeCallback != null) add(Capability.OBSERVE)
            }

            override fun prepare(stream: StreamInfo, services: Services?): Reply<StreamPlan> =
                prepareCallback?.invoke(stream, services) ?: super.prepare(stream, services)

            override fun event(stream: StreamInfo, phase: Phase, services: Services?): Reply<Void> =
                eventCallback?.invoke(stream, phase, services) ?: super.event(stream, phase, services)

            override fun invoke(request: Request): Reply<ByteArray> =
                invokeCallback?.invoke(request) ?: super.invoke(request)

            override fun observe(stream: StreamInfo, media: Media): Reply<Void> =
                observeCallback?.invoke(stream, media) ?: super.observe(stream, media)

            override fun close() { closeCallback?.invoke() }
        }
    }
}

fun plugin(configure: PluginBuilder.() -> Unit): Plugin = PluginBuilder().apply(configure).build()

/** Attach for one scope, with the same ownership and diagnostics as Java try-with-resources. */
inline fun <T> Plugin.withHost(block: (Host) -> T): T = Host.attach(this).use(block)
