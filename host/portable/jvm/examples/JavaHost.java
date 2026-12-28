import org.streaming.portable.sdk.*;

public final class JavaHost {
    private static void useController(Host host) {
        StreamInfo stream = StreamInfo.builder(7, 1, 1920, 1080, 60).controller(true).build();
        StreamPlan plan = host.prepare(stream).getValue();
        System.out.println("Proposed stick deadzone " + plan.getStickDeadzone());
        if (!Integer.valueOf(4096).equals(plan.getStickDeadzone())) {
            throw new IllegalStateException("Expected the example controller profile");
        }
    }

    public static void main(String[] args) {
        try (Host nativeHost = Host.open(args[0])) {
            useController(nativeHost);
        }

        Plugin controller = new Plugin() {
            @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
                return Reply.fulfilled(StreamPlan.builder().stickDeadzone(4096).build());
            }
        };
        try (Host embeddedHost = Host.attach(controller)) {
            useController(embeddedHost);
        }
    }
}
