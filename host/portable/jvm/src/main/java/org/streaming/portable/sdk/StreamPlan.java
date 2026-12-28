package org.streaming.portable.sdk;

/** Session preferences. A null property leaves that choice to the host. */
public final class StreamPlan {
    private final String preferEncoder;
    private final Integer rumblePercent;
    private final Integer hapticsPercent;
    private final Integer stickDeadzone;
    private final Boolean invertLeftY;
    private final Boolean invertRightY;

    private StreamPlan(Builder builder) {
        preferEncoder = builder.preferEncoder;
        rumblePercent = builder.rumblePercent;
        hapticsPercent = builder.hapticsPercent;
        stickDeadzone = builder.stickDeadzone;
        invertLeftY = builder.invertLeftY;
        invertRightY = builder.invertRightY;
    }

    public String getPreferEncoder() { return preferEncoder; }
    public Integer getRumblePercent() { return rumblePercent; }
    public Integer getHapticsPercent() { return hapticsPercent; }
    public Integer getStickDeadzone() { return stickDeadzone; }
    public Boolean getInvertLeftY() { return invertLeftY; }
    public Boolean getInvertRightY() { return invertRightY; }

    public static Builder builder() { return new Builder(); }

    public static final class Builder {
        private String preferEncoder;
        private Integer rumblePercent;
        private Integer hapticsPercent;
        private Integer stickDeadzone;
        private Boolean invertLeftY;
        private Boolean invertRightY;

        private Builder() {}

        public Builder preferEncoder(String value) { preferEncoder = value; return this; }
        public Builder rumblePercent(int value) { rumblePercent = value; return this; }
        public Builder hapticsPercent(int value) { hapticsPercent = value; return this; }
        public Builder stickDeadzone(int value) { stickDeadzone = value; return this; }
        public Builder invertLeftY(boolean value) { invertLeftY = value; return this; }
        public Builder invertRightY(boolean value) { invertRightY = value; return this; }
        public StreamPlan build() { return new StreamPlan(this); }
    }
}
