package org.streaming.portable.sdk;

import static java.nio.charset.StandardCharsets.UTF_8;

import java.nio.ByteBuffer;

/** Private JNI transport. Arrays own all bytes crossing the JVM boundary. */
final class Bridge {
    static {
        System.loadLibrary("streaming_portable_jni");
        if (version() != 1) throw new UnsatisfiedLinkError("Streaming ABI version 1 is required");
    }

    private static native int version();
    static native int attach(Bridge plugin, long[] handle);
    static native int open(byte[] path, long[] handle, long[] rollbackMeta, byte[][] rollbackBody);
    private static native void dispatch(long host, long[] stream, int phase, Bridge services,
            long[] meta, byte[][] body);
    private static native void invoke(long target, boolean service, byte[] id, long major,
            byte[] operation, byte[] data, long[] meta, byte[][] body);
    static native void observe(long host, long[] stream, long[] descriptor, ByteBuffer[] planes,
            long[] meta, byte[][] body);
    private static native void release(long host, long[] meta, byte[][] body);

    static Packet session(long host, StreamInfo stream, Phase phase, Services services) {
        Packet packet = new Packet();
        dispatch(host, stream.nativeValues(), phase == null ? 0 : phase.ordinal() + 1,
                services == null ? null : new Bridge(null, services), packet.meta, packet.body);
        return packet;
    }

    static Reply<byte[]> call(long target, boolean service, Request request) {
        Packet packet = new Packet();
        invoke(target, service, request.getInterfaceId().getBytes(UTF_8), request.getMajor(),
                request.getOperation().getBytes(UTF_8), request.getData(), packet.meta, packet.body);
        return new Reply<>(packet.body[2], packet.outcome());
    }

    static Reply<Void> destroy(long host) {
        Packet packet = new Packet();
        release(host, packet.meta, packet.body);
        return packet.acknowledgment();
    }

    private final Plugin plugin;
    private final int capabilityMask;
    private final Services services;

    Bridge(Plugin plugin, Services services) {
        int mask = 0;
        if (plugin != null) {
            try {
                for (Capability cap : plugin.getCapabilities()) mask |= 1 << cap.ordinal();
            } catch (SdkException explained) {
                throw explained;
            } catch (Throwable unexpected) {
                throw new SdkException(SdkException.Status.FAILED,
                        "The plugin could not declare its capabilities", "The host did not attach this plugin");
            }
        }
        capabilityMask = mask;
        this.plugin = plugin;
        this.services = services;
    }

    // The per-instance monitor publishes callback state across native host
    // threads. Never retain a native service table past its callback.
    private synchronized void onSession(long[] stream, int phase, long pointer, long[] meta, byte[][] body) {
        ScopedServices grants = pointer == 0 ? null : new ScopedServices(pointer);
        try {
            new Packet(meta, body).complete(() -> phase == 0
                    ? plugin.prepare(new StreamInfo(stream), grants)
                    : plugin.event(new StreamInfo(stream), Phase.values()[phase - 1], grants),
                    phase == 0 ? StreamPlan.class : Void.class,
                    phase == 0 ? "The host retains its stream preferences" : "The event was not acknowledged");
        } finally {
            if (grants != null) grants.pointer = 0;
        }
    }

    private synchronized void onInvoke(byte[] id, long major, byte[] operation, byte[] data, long[] meta, byte[][] body) {
        new Packet(meta, body).complete(() -> {
            Request request = new Request(new String(id, UTF_8), major, new String(operation, UTF_8), data);
            return plugin != null ? plugin.invoke(request) : services.invoke(request);
        }, byte[].class, "The caller received no service reply");
    }

    private synchronized void onObserve(long[] stream, long[] descriptor, ByteBuffer[] buffers, long[] meta, byte[][] body) {
        Media media = Media.borrow(descriptor, buffers);
        try {
            new Packet(meta, body).complete(() -> plugin.observe(new StreamInfo(stream), media),
                    Void.class, "Media delivery continues without this observation");
        } finally {
            media.expire();
        }
    }

    private synchronized void onClose(long[] meta, byte[][] body) {
        new Packet(meta, body).complete(() -> {
            plugin.close();
            return Reply.acknowledged();
        }, Void.class, "The host retires this plugin and continues other cleanup");
    }

    private static final class ScopedServices implements Services {
        private final Thread owner = Thread.currentThread();
        private long pointer;

        ScopedServices(long pointer) { this.pointer = pointer; }

        @Override public Reply<byte[]> invoke(Request request) {
            if (owner != Thread.currentThread() || pointer == 0) {
                throw new IllegalStateException("Services can only be used during their callback on its thread");
            }
            return call(pointer, true, request);
        }
    }

    private interface Callback { Reply<?> run(); }

    // Mirrors the named metadata and body slots in jni.c. Zero is absent for each optional bit.
    static final class Packet {
        final long[] meta;
        final byte[][] body;

        Packet() { this(new long[10], new byte[3][]); }
        Packet(long[] meta, byte[][] body) {
            this.meta = meta;
            this.body = body;
        }

        Outcome outcome() {
            int code = (int) meta[0];
            int action = (int) meta[1];
            Long auditId = meta[2] == 1 ? meta[3] : null;
            if (action == 1 && code == 0 && auditId == null) return Outcome.SUCCESS;
            if (action < 2 || action > 4 || (action == 4) != (code != 0)
                    || body[0] == null || body[1] == null) {
                throw new SdkException(code == 0 ? SdkException.Status.CONTRACT : SdkException.Status.fromCode(code),
                        "The native call did not provide a valid outcome", "No plugin result was applied", auditId);
            }
            Outcome value = new Outcome(Outcome.Action.values()[action - 1],
                    new String(body[0], UTF_8), new String(body[1], UTF_8), auditId);
            if (code != 0) throw new SdkException(SdkException.Status.fromCode(code), value);
            return value;
        }

        Reply<Void> acknowledgment() { return new Reply<>(null, outcome()); }

        Reply<StreamPlan> plan() {
            Outcome outcome = outcome();
            StreamPlan.Builder plan = StreamPlan.builder();
            int flags = (int) meta[4];
            if ((flags & 1) != 0) plan.preferEncoder(new String(body[2], UTF_8));
            if ((flags & 2) != 0) plan.rumblePercent((int) meta[5]);
            if ((flags & 4) != 0) plan.hapticsPercent((int) meta[6]);
            if ((flags & 8) != 0) plan.stickDeadzone((int) meta[7]);
            if ((flags & 16) != 0) plan.invertLeftY(meta[8] != 0);
            if ((flags & 32) != 0) plan.invertRightY(meta[9] != 0);
            return new Reply<>(plan.build(), outcome);
        }

        void complete(Callback callback, Class<?> expected, String effect) {
            try {
                Reply<?> reply = callback.run();
                Outcome decision = reply == null ? null : reply.getOutcome();
                if (decision == null || (expected == Void.class ? reply.getValue() != null
                        : !expected.isInstance(reply.getValue()))) {
                    throw new SdkException(SdkException.Status.CONTRACT, "The callback returned no valid result",
                            effect, decision == null ? null : decision.getAuditId());
                }
                if (expected == StreamPlan.class) writePlan((StreamPlan) reply.getValue());
                if (expected == byte[].class) body[2] = (byte[]) reply.getValue();
                writeOutcome(0, reply.getOutcome());
            } catch (SdkException failure) {
                writeOutcome(failure.getStatus().ordinal() + 1, failure.getOutcome());
            } catch (Throwable unexpected) {
                // Arbitrary exception messages may contain secrets or user content.
                writeOutcome(SdkException.Status.FAILED.ordinal() + 1,
                        new Outcome(Outcome.Action.FAILURE, "A managed callback threw an exception", effect, null));
            }
        }

        private void writeOutcome(int status, Outcome outcome) {
            meta[0] = status;
            meta[1] = outcome.getAction().ordinal() + 1;
            if (outcome.getAuditId() != null) {
                meta[2] = 1;
                meta[3] = outcome.getAuditId();
            }
            body[0] = outcome.getReason().getBytes(UTF_8);
            body[1] = outcome.getEffect().getBytes(UTF_8);
        }

        private void writePlan(StreamPlan plan) {
            if (plan.getPreferEncoder() != null) {
                meta[4] |= 1;
                body[2] = plan.getPreferEncoder().getBytes(UTF_8);
            }
            if (plan.getRumblePercent() != null) { meta[4] |= 2; meta[5] = plan.getRumblePercent(); }
            if (plan.getHapticsPercent() != null) { meta[4] |= 4; meta[6] = plan.getHapticsPercent(); }
            if (plan.getStickDeadzone() != null) { meta[4] |= 8; meta[7] = plan.getStickDeadzone(); }
            if (plan.getInvertLeftY() != null) { meta[4] |= 16; meta[8] = plan.getInvertLeftY() ? 1 : 0; }
            if (plan.getInvertRightY() != null) { meta[4] |= 32; meta[9] = plan.getInvertRightY() ? 1 : 0; }
        }
    }
}
