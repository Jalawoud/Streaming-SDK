package com.vibeshine.streaming

/** Open and deterministically retire an endpoint on this platform thread. */
fun <T> withEndpoint(
    domain: String,
    config: ByteArray = byteArrayOf(),
    peer: Endpoint.Peer? = null,
    block: (Endpoint) -> T
): T = Endpoint.open(domain, config, peer).use(block)

operator fun Endpoint.invoke(method: String, input: ByteArray = byteArrayOf()): ByteArray =
    call(method, input)

/** Open on this platform thread with the selected capabilities and close after the block. */
fun <T> withSharedEndpoint(
    domain: String,
    vararg services: Endpoint.Shared,
    config: ByteArray = byteArrayOf(),
    peer: Endpoint.Peer? = null,
    block: (Endpoint) -> T
): T = Endpoint.openShared(domain, config, peer, *services).use(block)

fun <T> Endpoint.withService(name: String, block: (Endpoint.Shared) -> T): T =
    share(name).use(block)

/** Both lambdas execute synchronously. Calling next twice returns PRESENT_USED. */
fun presentFrame(hook: (next: () -> Int) -> Int, downstream: () -> Int): Int =
    Endpoint.present({ next -> hook { next.submit() } }, downstream)
