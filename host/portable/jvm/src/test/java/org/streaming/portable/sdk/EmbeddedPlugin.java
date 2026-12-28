package org.streaming.portable.sdk;

/** Instantiated from C with a local reference, then used from a native thread. */
public final class EmbeddedPlugin implements Plugin {
    private int events;
    private static volatile int releases;

    @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services grants) {
        if (stream.getSessionId() != 42 || grants == null) throw SdkException.unsupported();
        Request request = new Request("example.controller", 1, "profile", new byte[] {3, 4});
        int deadzone = grants.invoke(request).getValue()[0];
        return Reply.fulfilled(StreamPlan.builder().stickDeadzone(deadzone).build());
    }

    @Override public Reply<Void> event(StreamInfo stream, Phase phase, Services grants) {
        if (phase == Phase.CONNECTED) events++;
        return Reply.acknowledged();
    }

    @Override public Reply<Void> observe(StreamInfo stream, Media media) {
        if (media.getKind() != Media.Kind.OPUS || media.getPlane(0).read(2) != 3) {
            throw SdkException.unsupported();
        }
        return Reply.acknowledged();
    }

    @Override public Reply<byte[]> invoke(Request request) {
        if (!request.matches("example.session", 1, "count")) throw SdkException.unsupported();
        return Reply.fulfilled(new byte[] {(byte)events});
    }

    @Override public void close() { releases++; }
    public static int releases() { return releases; }
}
