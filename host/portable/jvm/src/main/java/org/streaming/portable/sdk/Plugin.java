package org.streaming.portable.sdk;

/**
 * A trusted, synchronous plugin. Keep callbacks short and thread-independent.
 * Services is null when the host granted no service access.
 * Throw SdkException for an explained failure. Other exceptions are sanitized.
 */
public interface Plugin extends AutoCloseable {
    /** Override to explicitly select a subset of installed entry points. */
    default java.util.Set<Capability> getCapabilities() {
        return Capability.implementedBy(this);
    }

    default Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
        throw SdkException.unsupported();
    }

    default Reply<Void> event(StreamInfo stream, Phase phase, Services services) {
        throw SdkException.unsupported();
    }

    default Reply<byte[]> invoke(Request request) {
        throw SdkException.unsupported();
    }

    /** The host alone decides whether to grant synchronous read-only observation. */
    default Reply<Void> observe(StreamInfo stream, Media media) {
        throw SdkException.unsupported();
    }

    /** Called once after ownership transfers to the host, including after a failed request. */
    @Override default void close() {}
}
