package org.streaming.portable.sdk;

import java.util.Objects;

/**
 * Negotiated request before host fallback. Session ID, generation and bitrate use
 * the original unsigned 64-bit patterns. All 32-bit quantities are widened.
 */
public final class StreamInfo {
    public enum Codec { H264, HEVC, AV1, PYROWAVE }

    private static final int RESUMING = 1;
    private static final int HDR_REQUESTED = 2;
    private static final int AUDIO = 4;
    private static final int CONTROLLER = 8;
    private static final int HAPTICS_PCM = 16;

    // Matches stream_values in jni.c. This is a private JNI transfer array, never a C struct.
    private final long[] fields;

    StreamInfo(long[] fields) { this.fields = fields; }
    long[] nativeValues() { return fields; }

    public long getSessionId() { return fields[0]; }
    public long getGeneration() { return fields[1]; }
    public long getBitrateBps() { return fields[2]; }
    public long getAppId() { return fields[3]; }
    public long getWidth() { return fields[4]; }
    public long getHeight() { return fields[5]; }
    public long getFps() { return fields[6]; }
    public Codec getCodec() { return Codec.values()[(int) fields[7] - 1]; }
    public int getBitDepth() { return (int) fields[8]; }
    public int getChroma() { return (int) fields[9]; }
    public long getAudioDurationMs() { return fields[10]; }
    public boolean isResuming() { return (fields[11] & RESUMING) != 0; }
    public boolean isHdrRequested() { return (fields[11] & HDR_REQUESTED) != 0; }
    public boolean hasAudio() { return (fields[11] & AUDIO) != 0; }
    public boolean hasController() { return (fields[11] & CONTROLLER) != 0; }
    public boolean hasHapticsPcm() { return (fields[11] & HAPTICS_PCM) != 0; }

    public static Builder builder(long sessionId, long generation, long width, long height, long fps) {
        return new Builder(sessionId, generation, width, height, fps);
    }

    public static final class Builder {
        private final long[] fields;

        private Builder(long sessionId, long generation, long width, long height, long fps) {
            fields = new long[] {sessionId, generation, 0, 0, u32(width), u32(height), u32(fps),
                    Codec.H264.ordinal() + 1, 8, 420, 0, 0};
        }

        private static long u32(long value) {
            if (value < 0 || value > 0xffffffffL) throw new IllegalArgumentException("Expected uint32");
            return value;
        }

        public Builder bitrateBps(long value) { fields[2] = value; return this; }
        public Builder appId(long value) { fields[3] = u32(value); return this; }
        public Builder codec(Codec value) { fields[7] = Objects.requireNonNull(value).ordinal() + 1; return this; }
        public Builder bitDepth(int value) { fields[8] = value; return this; }
        public Builder chroma(int value) { fields[9] = value; return this; }
        public Builder audioDurationMs(long value) { fields[10] = u32(value); return this; }
        public Builder resuming(boolean value) { return flag(RESUMING, value); }
        public Builder hdrRequested(boolean value) { return flag(HDR_REQUESTED, value); }
        public Builder audio(boolean value) { return flag(AUDIO, value); }
        public Builder controller(boolean value) { return flag(CONTROLLER, value); }
        public Builder hapticsPcm(boolean value) { return flag(HAPTICS_PCM, value); }

        private Builder flag(int bit, boolean enabled) {
            if (enabled) fields[11] |= bit;
            else fields[11] &= ~bit;
            return this;
        }

        public StreamInfo build() { return new StreamInfo(fields.clone()); }
    }
}
