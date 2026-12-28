package org.streaming.portable.sdk;

import java.util.Objects;

/** A failed local operation. This exception never grants permission to terminate a stream. */
public final class SdkException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    public enum Status {
        INVALID, INCOMPATIBLE, UNAVAILABLE, UNSUPPORTED, FAILED, CONTRACT, BUSY, LIMIT, DENIED;

        static Status fromCode(int code) {
            return code >= 1 && code <= values().length ? values()[code - 1] : CONTRACT;
        }
    }

    private final Status status;
    private final Outcome outcome;

    public SdkException(Status status, String reason, String effect) {
        this(status, reason, effect, null);
    }

    public SdkException(Status status, String reason, String effect, Long auditId) {
        this(status, new Outcome(Outcome.Action.FAILURE, reason, effect, auditId));
    }

    SdkException(Status status, Outcome outcome) {
        super(outcome.getReason() + ". " + outcome.getEffect());
        this.status = Objects.requireNonNull(status);
        this.outcome = outcome;
    }

    public Status getStatus() { return status; }
    public Outcome getOutcome() { return outcome; }

    public static SdkException unsupported() {
        return new SdkException(Status.UNSUPPORTED, "The plugin does not implement this operation",
                "The host retains its current behavior");
    }
}
