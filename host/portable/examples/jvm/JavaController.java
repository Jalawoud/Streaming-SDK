package example;

import org.streaming.portable.sdk.*;

public final class JavaController implements Plugin {
    private byte lastPhase;

    public static Plugin create() { return new JavaController(); }

    @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
        return Reply.fulfilled(StreamPlan.builder()
                .stickDeadzone(4096).invertRightY(true).rumblePercent(50).build());
    }

    @Override public Reply<Void> event(StreamInfo stream, Phase phase, Services services) {
        lastPhase = (byte) (phase.ordinal() + 1);
        return Reply.acknowledged();
    }

    @Override public Reply<byte[]> invoke(Request request) {
        if (!request.matches("example.session", 1, "phase")) throw SdkException.unsupported();
        if (request.getData().length != 0) {
            throw new SdkException(SdkException.Status.INVALID,
                    "A phase query requires an empty request", "No phase was returned");
        }
        return Reply.fulfilled(new byte[] { lastPhase });
    }
}
