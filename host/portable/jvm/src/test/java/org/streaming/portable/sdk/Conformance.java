package org.streaming.portable.sdk;

import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.EnumSet;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

import static org.streaming.portable.sdk.SdkException.Status.*;

public final class Conformance {
    private static final StreamInfo STREAM = StreamInfo.builder(-4, 3, 3840, 2160, 120)
            .appId(0xffffffffL).bitrateBps(80_000_000).codec(StreamInfo.Codec.AV1)
            .bitDepth(10).chroma(444).audioDurationMs(5).audio(true).resuming(true)
            .controller(true).hapticsPcm(true).hdrRequested(true).build();
    private static final Request PHASE = new Request("example.session", 1, "phase", new byte[0]);

    private Conformance() {}

    static void check(boolean condition) {
        if (!condition) throw new AssertionError();
    }

    private static Outcome expect(SdkException.Status status, Runnable operation) {
        try {
            operation.run();
            throw new AssertionError("Expected " + status);
        } catch (SdkException failure) {
            check(failure.getStatus() == status);
            Outcome outcome = failure.getOutcome();
            check(outcome.getAction() == Outcome.Action.FAILURE);
            check(!outcome.getReason().isEmpty() && !outcome.getEffect().isEmpty());
            return outcome;
        }
    }

    private static void expired(Runnable operation) {
        try {
            operation.run();
            throw new AssertionError("Expected a closed handle or an expired grant");
        } catch (IllegalStateException expected) {
            check(expected.getMessage() != null);
        }
    }

    private static void wrongThread(Runnable operation) {
        FutureTask<Void> task = new FutureTask<>(() -> {
            expired(operation);
            return null;
        });
        new Thread(task).start();
        try {
            task.get(5, TimeUnit.SECONDS);
        } catch (Exception error) {
            throw new AssertionError(error);
        }
    }

    private static void dynamic(String path) {
        expect(INVALID, () -> Host.open("relative.plugin"));
        List<Outcome> warnings = new ArrayList<>();
        try (Host host = Host.open(path).onWarning(warnings::add); Host other = Host.open(path)) {
            check(host.getCapabilities().containsAll(EnumSet.of(Capability.PREPARE, Capability.EVENT, Capability.INVOKE)));
            StreamPlan plan = host.prepare(STREAM).getValue();
            check(plan.getStickDeadzone() == 4096 && plan.getRumblePercent() == 50);
            check(plan.getInvertRightY() && plan.getInvertLeftY() == null);
            check(plan.getHapticsPercent() == null && plan.getPreferEncoder() == null);
            for (Phase phase : Phase.values()) {
                host.event(STREAM, phase);
                check(Arrays.equals(host.invoke(PHASE).getValue(), new byte[] {(byte)(phase.ordinal() + 1)}));
            }
            check(other.invoke(PHASE).getValue()[0] == 0);
            expect(UNSUPPORTED, () -> host.invoke(new Request("example.session", 2, "phase", new byte[0])));
            check(warnings.size() == 1);
            host.event(STREAM, Phase.PAUSED);
            check(host.invoke(PHASE).getValue()[0] == 4);
        }
    }

    private static void dynamicMedia(String path) {
        List<Outcome> warnings = new ArrayList<>();
        Request count = new Request("example.media", 1, "count", new byte[0]);
        try (Host host = Host.open(path).onWarning(warnings::add)) {
            check(host.getCapabilities().equals(EnumSet.of(Capability.OBSERVE, Capability.INVOKE)));
            ByteBuffer data = ByteBuffer.allocateDirect(8).putLong(0, 0xff0000ff0000ffffL);
            Media.Plane plane = Media.Plane.cpu(data, 8);
            Media frame = Media.rawVideo(1, 0, 2, 1, Media.PixelFormat.RGBA8, plane);
            Outcome first = host.observe(STREAM, frame).getOutcome();
            check(first.getAction() == Outcome.Action.DEGRADED && first.getAuditId() == 1001L);
            check(warnings.size() == 1 && warnings.get(0) == first);
            expect(INVALID, () -> host.observe(STREAM,
                    Media.rawVideo(2, 0, 3, 1, Media.PixelFormat.RGBA8, plane)));
            check(Arrays.equals(host.invoke(count).getValue(), new byte[] {1, 0, 0, 0, 0, 0, 0, 0}));
            check(host.observe(STREAM, frame).getOutcome().getAction() == Outcome.Action.FULFILLED);
            check(Arrays.equals(host.invoke(count).getValue(), new byte[] {2, 0, 0, 0, 0, 0, 0, 0}));
            check(data.getLong(0) == 0xff0000ff0000ffffL);
        }
    }

    private static void managed() {
        List<Outcome> warnings = new ArrayList<>();
        AtomicReference<Services> retained = new AtomicReference<>();
        AtomicInteger calls = new AtomicInteger();
        Services services = request -> {
            if (!request.matches("example.session", 1, "phase")) {
                throw new SdkException(DENIED, "Missing method grant", "The operation was skipped", -7L);
            }
            calls.incrementAndGet();
            return Reply.fulfilled(new byte[] {23});
        };
        Plugin plugin = new Plugin() {
            @Override public Reply<StreamPlan> prepare(StreamInfo s, Services granted) {
                check(s.getSessionId() == -4 && s.getGeneration() == 3 && s.getAppId() == 0xffffffffL);
                check(s.getWidth() == 3840 && s.getHeight() == 2160 && s.getFps() == 120);
                check(s.getCodec() == StreamInfo.Codec.AV1 && s.getBitrateBps() == 80_000_000);
                check(s.getBitDepth() == 10 && s.getChroma() == 444 && s.getAudioDurationMs() == 5);
                check(s.hasAudio() && s.hasController() && s.hasHapticsPcm() && s.isHdrRequested() && s.isResuming());
                if (granted == null) return Reply.fulfilled(StreamPlan.builder().build());
                retained.set(granted);
                wrongThread(() -> granted.invoke(PHASE));
                StreamPlan plan = StreamPlan.builder().stickDeadzone(32767).rumblePercent(0)
                        .hapticsPercent(granted.invoke(PHASE).getValue()[0]).preferEncoder("example/cpu")
                        .invertLeftY(false).invertRightY(true).build();
                return Reply.degraded(plan, "Hardware unavailable 🎮", "Using the CPU encoder").withAuditId(-9);
            }
            @Override public Reply<Void> event(StreamInfo s, Phase phase, Services granted) {
                if (phase == Phase.ABORTED) throw new IllegalArgumentException("private token");
                if (granted != null) granted.invoke(new Request("example.session", 1, "write", new byte[0]));
                return Reply.acknowledged();
            }
            @Override public void close() {
                throw new SdkException(FAILED, "A final release failed", "The host can close the plugin");
            }
        };
        try (Host host = Host.attach(plugin).onWarning(warnings::add)) {
            expect(INVALID, () -> host.prepare(StreamInfo.builder(1, 1, 1, 1, 1).bitDepth(15).build()));
            Reply<StreamPlan> reply = host.prepare(STREAM, services);
            check(reply.getOutcome().getAction() == Outcome.Action.DEGRADED);
            check(reply.getOutcome().getReason().equals("Hardware unavailable 🎮"));
            check(reply.getOutcome().getAuditId() == -9L);
            StreamPlan plan = reply.getValue();
            check(plan.getRumblePercent() == 0 && plan.getHapticsPercent() == 23 && plan.getStickDeadzone() == 32767);
            check(!plan.getInvertLeftY() && plan.getInvertRightY() && plan.getPreferEncoder().equals("example/cpu"));
            expired(() -> retained.get().invoke(PHASE));
            Outcome denied = expect(DENIED, () -> host.event(STREAM, Phase.PAUSED, services));
            check(denied.getAuditId() == -7L && denied.getReason().equals("Missing method grant"));
            check(calls.get() == 1);
            check(!expect(FAILED, () -> host.event(STREAM, Phase.ABORTED)).getReason().contains("private"));
            expect(UNSUPPORTED, () -> host.invoke(PHASE));
            check(host.prepare(STREAM).getValue().getStickDeadzone() == null);
            host.event(STREAM, Phase.ACTIVATED);
        }
        check(warnings.size() == 6);
        check(warnings.get(5).getReason().equals("A final release failed"));
    }

    private static Request request(String operation, byte... data) {
        return new Request("example.test", 0xffffffffL, operation, data);
    }

    // Replay the SDK outcome scenarios plus a lost diagnostic and cleanup failure.
    private static void scenarios() {
        List<Outcome> warnings = new ArrayList<>();
        Plugin plugin = new Plugin() {
            @Override public Reply<byte[]> invoke(Request request) {
                check(request.getMajor() == 0xffffffffL);
                switch (request.getOperation()) {
                    case "fulfilled": return Reply.fulfilled(request.getData());
                    case "idle": return Reply.fulfilled(new byte[0]);
                    case "fallback": return Reply.fallback(new byte[] {9}, "No profile", "Using defaults").withAuditId(0);
                    case "failed": throw new SdkException(FAILED, "Service unavailable", "The reply was omitted");
                    case "unanswered": return null;
                    case "unexplained": return Reply.degraded(new byte[0], "", "Using defaults");
                    case "contradiction": return new Reply<>(new byte[] {88},
                            new Outcome(Outcome.Action.FAILURE, "No profile", "No reply", null));
                    case "over": return Reply.fulfilled(new byte[Request.MAX_BYTES + 1]);
                    default: throw SdkException.unsupported();
                }
            }

            @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
                return Reply.fulfilled(StreamPlan.builder().stickDeadzone(32768).build());
            }

            @Override public void close() { throw new AssertionError("cleanup failed"); }
        };
        try (Host host = Host.attach(plugin).onWarning(warning -> {
            warnings.add(warning);
            throw new AssertionError("lost diagnostic");
        })) {
            check(host.invoke(request("fulfilled", (byte)7)).getValue()[0] == 7);
            check(host.invoke(request("idle")).getValue().length == 0);
            Reply<byte[]> fallback = host.invoke(request("fallback"));
            check(fallback.getValue()[0] == 9 && fallback.getOutcome().getAction() == Outcome.Action.FALLBACK);
            check(fallback.getOutcome().getAuditId() == 0 && warnings.size() == 1);
            expect(FAILED, () -> host.invoke(request("failed")));
            expect(CONTRACT, () -> host.invoke(request("unanswered")));
            expect(CONTRACT, () -> host.invoke(request("unexplained")));
            expect(CONTRACT, () -> host.invoke(request("contradiction")));
            expect(CONTRACT, () -> host.prepare(STREAM));
            expect(LIMIT, () -> host.invoke(request("over")));
            byte[] payload = new byte[Request.MAX_BYTES];
            payload[19] = -3;
            payload[payload.length - 1] = 43;
            check(Arrays.equals(payload, host.invoke(request("fulfilled", payload)).getValue()));
        }
        check(warnings.size() == 8);
    }

    private static void receipts(long id) {
        List<Outcome> warnings = new ArrayList<>();
        Plugin plugin = new Plugin() {
            @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services grants) {
                if (stream.getGeneration() == 1) {
                    return Reply.<StreamPlan>fallback(null, "No profile", "Use defaults").withAuditId(id);
                }
                String name = stream.getGeneration() == 2 ? "bad\0name" : new String(new char[258]).replace('\0', 'a');
                StreamPlan plan = StreamPlan.builder().preferEncoder(name).build();
                return Reply.degraded(plan, "Using a substitute", "The encoder changed").withAuditId(id);
            }

            @Override public Reply<byte[]> invoke(Request request) {
                switch (request.getOperation()) {
                    case "over":
                        return Reply.fallback(new byte[Request.MAX_BYTES + 1],
                                "Missing profile", "Using defaults").withAuditId(id);
                    case "missing":
                        return Reply.<byte[]>degraded(null, "Missing profile", "No reply").withAuditId(id);
                    case "malformed":
                        throw new SdkException(DENIED, "private\ntext", "Not dispatched", id);
                    default: return Reply.fulfilled(new byte[] {91});
                }
            }

            @Override public Reply<Void> event(StreamInfo stream, Phase phase, Services granted) {
                granted.invoke(PHASE);
                return Reply.acknowledged();
            }
        };
        try (Host host = Host.attach(plugin).onWarning(warnings::add)) {
            for (long generation = 1; generation <= 3; generation++) {
                StreamInfo request = StreamInfo.builder(1, generation, 1920, 1080, 60).build();
                check(expect(CONTRACT, () -> host.prepare(request)).getAuditId() == id);
            }
            check(expect(LIMIT, () -> host.invoke(request("over"))).getAuditId() == id);
            check(expect(CONTRACT, () -> host.invoke(request("missing"))).getAuditId() == id);
            check(expect(CONTRACT, () -> host.invoke(request("malformed"))).getAuditId() == id);
            // Carry failed host services back through the plugin and the second JNI boundary.
            for (String operation : new String[] {"over", "missing", "malformed"}) {
                Services services = ignored -> plugin.invoke(request(operation));
                SdkException.Status status = operation.equals("over") ? LIMIT : CONTRACT;
                check(expect(status, () -> host.event(STREAM, Phase.CONNECTED, services)).getAuditId() == id);
            }
            check(warnings.size() == 9);
            for (Outcome warning : warnings) {
                check(warning.getAuditId() == id && !warning.getReason().contains("private"));
            }
            Reply<byte[]> recovered = host.invoke(request("recovered"));
            check(recovered.getValue()[0] == 91 && recovered.getOutcome().getAuditId() == null);
        }
    }

    private static void rollback(String rejected, String accepted) {
        List<Outcome> warnings = new ArrayList<>();
        Outcome startup = expect(INCOMPATIBLE, () -> Host.open(rejected, warning -> {
            warnings.add(warning);
            throw new AssertionError("Diagnostic failure must preserve the original startup error");
        }));
        check(startup.getAuditId() == null && warnings.size() == 1);
        Outcome cleanup = warnings.get(0);
        check(cleanup.getAction() == Outcome.Action.FAILURE && cleanup.getAuditId() == 8702L);
        check(cleanup.getReason().contains("final report") && cleanup.getEffect().contains("closed"));
        try (Host healthy = Host.open(accepted, warnings::add)) {
            check(healthy.prepare(STREAM).getValue().getStickDeadzone() == 4096);
        }
        check(warnings.size() == 1);
    }

    private static void media() {
        AtomicReference<Media.Plane> retained = new AtomicReference<>();
        AtomicInteger observed = new AtomicInteger();
        Plugin observer = new Plugin() {
            @Override public Reply<Void> observe(StreamInfo stream, Media frame) {
                check(stream.getSessionId() == -4);
                check(frame.getSequence() == -1L && frame.getTimestampNs() == 55);
                Media.Plane first = frame.getPlane(0);
                retained.set(first);
                observed.incrementAndGet();
                switch (frame.getKind()) {
                    case OPUS:
                        check(first.getSize() == 3 && first.read(1) == 42);
                        wrongThread(() -> first.read(1));
                        byte[] copy = new byte[4];
                        first.copyTo(0, copy, 1, 3);
                        check(Arrays.equals(copy, new byte[] {0, 4, 42, 6}));
                        break;
                    case CODED_VIDEO:
                        check(frame.getCodec() == StreamInfo.Codec.HEVC && first.read(2) == 6);
                        check(frame.isKeyframe() && frame.isAfterInvalidation());
                        break;
                    case RAW_VIDEO:
                        check(frame.getWidth() == 2 && frame.getHeight() == 2);
                        if (frame.getStorage() == Media.Storage.CPU) {
                            check(frame.getPixelFormat() == Media.PixelFormat.NV12 && frame.getPlaneCount() == 2);
                            check(frame.getPlane(1).read(1) == -8 && first.getStride() == 2);
                        } else if (frame.getStorage() == Media.Storage.DMABUF) {
                            check(frame.getDrmFourcc() == 0x3231564e && frame.getModifier() == -2L);
                            check(first.getHandle() == 7 && first.getOffset() == 2048 && first.getAcquireFence() == 10);
                        } else {
                            check(first.borrowedHandle() == 91 && frame.getPixelFormat() == Media.PixelFormat.RGBA8);
                            check(first.getOffset() == (frame.getStorage() == Media.Storage.D3D11 ? 1 : 0));
                        }
                        break;
                    default: throw new AssertionError();
                }
                return Reply.acknowledged();
            }
        };

        ByteBuffer data = ByteBuffer.allocateDirect(5);
        data.put(1, (byte)4).put(3, (byte)6);
        data.position(1);
        data.limit(4);
        Media opus = Media.opus(-1L, 55, data);
        data.put(2, (byte)42);
        expired(() -> opus.getPlane(0).borrowedHandle());
        try (Host host = Host.attach(observer).onWarning(warning -> {})) {
            check(host.getCapabilities().equals(EnumSet.of(Capability.OBSERVE)));
            expect(UNSUPPORTED, () -> host.prepare(STREAM));
            host.observe(STREAM, opus);
            check(data.position() == 1 && data.limit() == 4);
            expired(() -> retained.get().read(0));
            host.observe(STREAM, Media.codedVideo(-1L, 55, StreamInfo.Codec.HEVC, true, true, data));
            Media.Plane y = Media.Plane.cpu(ByteBuffer.allocateDirect(4), 2);
            Media.Plane uv = Media.Plane.cpu(ByteBuffer.allocateDirect(2).put(1, (byte)-8), 2);
            expect(INVALID, () -> host.observe(STREAM, Media.rawVideo(-1L, 55, 2, 2, Media.PixelFormat.NV12, y)));
            host.observe(STREAM, Media.rawVideo(-1L, 55, 2, 2, Media.PixelFormat.NV12, y, uv));
            Media.Plane empty = Media.Plane.cpu(ByteBuffer.allocateDirect(0), 2);
            expect(INVALID, () -> host.observe(STREAM, Media.dmaBuf(-1L, 55, 2, 2, 0x3231564e, 0, empty)));
            expect(INVALID, () -> host.observe(STREAM, Media.rawVideo(-1L, 55, 2, 2, Media.PixelFormat.RGBA8,
                    Media.Plane.dmaBuf(0, 0, 8, -1))));
            // Descriptor transport only. These sentinel values are never used for device access.
            host.observe(STREAM, Media.dmaBuf(-1L, 55, 2, 2, 0x3231564e, -2L, Media.Plane.dmaBuf(7, 2048, 4, 10)));
            for (Media.Storage storage : new Media.Storage[] {
                    Media.Storage.D3D11, Media.Storage.CV_PIXEL_BUFFER, Media.Storage.AHARDWAREBUFFER}) {
                host.observe(STREAM, Media.surface(-1L, 55, 2, 2, Media.PixelFormat.RGBA8,
                        storage, 91, storage == Media.Storage.D3D11 ? 1 : 0));
            }
            expired(() -> retained.get().getHandle());
            check(observed.get() == 7);
        }
    }

    private static void failedAttachment() {
        AtomicInteger releases = new AtomicInteger();
        Plugin empty = new Plugin() {
            @Override public void close() { releases.incrementAndGet(); }
        };
        expect(INVALID, () -> Host.attach(empty));
        Plugin broken = new Plugin() {
            @Override public java.util.Set<Capability> getCapabilities() {
                throw new IllegalArgumentException("private capability details");
            }
            @Override public void close() { releases.incrementAndGet(); }
        };
        check(!expect(FAILED, () -> Host.attach(broken)).getReason().contains("private"));
        check(expect(DENIED, () -> Host.attach(new Plugin() {
            @Override public java.util.Set<Capability> getCapabilities() {
                throw new SdkException(DENIED, "Permission required", "The plugin remains disabled", 0L);
            }
        })).getAuditId() == 0);
        check(releases.get() == 0);
        empty.close();
        check(releases.get() == 1);
    }

    private static void concurrentClose() throws Exception {
        CountDownLatch entered = new CountDownLatch(1);
        CountDownLatch resume = new CountDownLatch(1);
        AtomicInteger releases = new AtomicInteger();
        Host host = Host.attach(new Plugin() {
            @Override public Reply<Void> event(StreamInfo stream, Phase phase, Services granted) {
                entered.countDown();
                try {
                    check(resume.await(5, TimeUnit.SECONDS));
                } catch (InterruptedException interrupted) {
                    Thread.currentThread().interrupt();
                    throw new AssertionError(interrupted);
                }
                return Reply.acknowledged();
            }
            @Override public void close() { releases.incrementAndGet(); }
        });
        FutureTask<Reply<Void>> call = new FutureTask<>(() -> host.event(STREAM, Phase.CONNECTED));
        new Thread(call).start();
        check(entered.await(5, TimeUnit.SECONDS));
        try {
            expect(BUSY, () -> host.prepare(STREAM));
            host.close();
            check(releases.get() == 0);
            expired(() -> host.prepare(STREAM));
        } finally {
            resume.countDown();
        }
        check(call.get(5, TimeUnit.SECONDS).getOutcome().getAction() == Outcome.Action.FULFILLED);
        host.close();
        check(releases.get() == 1);
    }

    public static void main(String[] args) throws Exception {
        dynamic(args[0]);
        if (args.length > 1) dynamicMedia(args[1]);
        if (args.length > 2) rollback(args[2], args[0]);
        receipts(0);
        receipts(-11);
        managed();
        scenarios();
        media();
        failedAttachment();
        concurrentClose();
    }
}
