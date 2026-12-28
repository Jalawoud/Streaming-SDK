package org.streaming.portable.sdk;

import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.EnumSet;
import java.util.Objects;
import java.util.Set;
import java.util.function.Consumer;
import java.util.logging.Logger;

/**
 * One trusted plugin instance. Use try-with-resources. Only one call may be in
 * flight. Closing during a call retires the handle when that call returns.
 */
public final class Host implements AutoCloseable {
    private final Set<Capability> capabilities;
    private long handle;
    private boolean busy;
    private boolean closed;
    private volatile Consumer<Outcome> warnings;

    private static void logWarning(Outcome outcome) {
        String audit = outcome.getAuditId() == null ? "" : " [audit " + Long.toUnsignedString(outcome.getAuditId()) + "]";
        Logger.getLogger(Host.class.getName()).warning(outcome.getReason() + ". " + outcome.getEffect() + audit);
    }

    private Host(byte[] path, Bridge plugin, Consumer<Outcome> warnings) {
        this.warnings = Objects.requireNonNull(warnings);
        long[] result = new long[2];
        int status;
        if (plugin != null) {
            status = Bridge.attach(plugin, result);
        } else {
            Bridge.Packet rollback = new Bridge.Packet();
            status = Bridge.open(path, result, rollback.meta, rollback.body);
            if (status != 0 && rollback.meta[1] != 0) {
                try {
                    report(rollback.outcome());
                } catch (SdkException failure) {
                    report(failure.getOutcome());
                }
            }
        }
        if (status != 0) throw new SdkException(SdkException.Status.fromCode(status),
                "The plugin could not be attached", "The host did not start this plugin");
        handle = result[0];
        EnumSet<Capability> offered = EnumSet.noneOf(Capability.class);
        for (Capability capability : Capability.values()) {
            if ((result[1] & (1 << capability.ordinal())) != 0) offered.add(capability);
        }
        capabilities = Collections.unmodifiableSet(offered);
    }

    /** Load an explicitly trusted native library. The plugin has the authority of this process. */
    public static Host open(String absolutePath) {
        return open(absolutePath, Host::logWarning);
    }

    /** Install the warning sink before loading, so even failed startup rollback is observable. */
    public static Host open(String absolutePath, Consumer<Outcome> warnings) {
        byte[] bytes = absolutePath.getBytes(StandardCharsets.UTF_8);
        if (absolutePath.indexOf('\0') >= 0 || !absolutePath.equals(new String(bytes, StandardCharsets.UTF_8))) {
            throw new IllegalArgumentException("Expected a UTF-8 path without NUL");
        }
        return new Host(bytes, null, warnings);
    }

    /** Transfer ownership of an embedded JVM plugin only after successful attachment. */
    public static Host attach(Plugin plugin) {
        return new Host(null, new Bridge(Objects.requireNonNull(plugin), null), Host::logWarning);
    }

    /** Receive changed outcomes and cleanup warnings. A failed diagnostic cannot change a result. */
    public Host onWarning(Consumer<Outcome> sink) {
        warnings = Objects.requireNonNull(sink);
        return this;
    }

    public Set<Capability> getCapabilities() { return capabilities; }

    /** Only call after authorizing the plugin to see this stream's media. */
    public Reply<Void> observe(StreamInfo stream, Media media) {
        return dispatch(h -> media.send(h, stream));
    }

    public Reply<StreamPlan> prepare(StreamInfo stream) { return prepare(stream, null); }

    public Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
        return dispatch(h -> Bridge.session(h, stream, null, services).plan());
    }

    public Reply<Void> event(StreamInfo stream, Phase phase) { return event(stream, phase, null); }

    public Reply<Void> event(StreamInfo stream, Phase phase, Services services) {
        Objects.requireNonNull(phase);
        return dispatch(h -> Bridge.session(h, stream, phase, services).acknowledgment());
    }

    public Reply<byte[]> invoke(Request request) {
        return dispatch(h -> Bridge.call(h, false, request));
    }

    private interface Operation<T> { Reply<T> run(long handle); }

    private <T> Reply<T> dispatch(Operation<T> operation) {
        long current;
        synchronized (this) {
            if (closed) throw new IllegalStateException("The plugin is closed");
            if (busy) throw new SdkException(SdkException.Status.BUSY,
                    "A call is already active", "The plugin did not receive this operation");
            busy = true;
            current = handle;
        }
        // The native call may enter a managed callback on another thread.
        try {
            Reply<T> reply = operation.run(current);
            report(reply.getOutcome());
            return reply;
        } catch (SdkException failure) {
            report(failure.getOutcome());
            throw failure;
        } finally {
            synchronized (this) {
                busy = false;
                current = takeRetiredHandle();
            }
            release(current);
        }
    }

    private void report(Outcome outcome) {
        if (outcome.getAction() == Outcome.Action.FULFILLED) return;
        try {
            warnings.accept(outcome);
        } catch (Throwable ignored) {
            // Logging is independent of the outcome delivered to the caller.
        }
    }

    @Override public void close() {
        long current;
        synchronized (this) {
            closed = true;
            current = takeRetiredHandle();
        }
        release(current);
    }

    private long takeRetiredHandle() {
        if (busy || !closed) return 0;
        long current = handle;
        handle = 0;
        return current;
    }

    private void release(long current) {
        if (current == 0) return;
        try {
            report(Bridge.destroy(current).getOutcome());
        } catch (SdkException warning) {
            report(warning.getOutcome());
        }
    }
}
