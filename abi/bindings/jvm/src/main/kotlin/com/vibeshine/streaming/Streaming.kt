package com.vibeshine.streaming

/** Open and deterministically retire an endpoint on this thread. */
fun <T> withEndpoint(
    domain: String,
    config: ByteArray = byteArrayOf(),
    peer: Endpoint.Peer? = null,
    block: (Endpoint) -> T
): T = Endpoint.open(domain, config, peer).use(block)

operator fun Endpoint.invoke(method: String, input: ByteArray = byteArrayOf()): ByteArray =
    call(method, input)
