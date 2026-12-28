package org.streaming.portable.sdk;

/** A successful operation, including its explanation when behavior changed. */
public final class Reply<T> {
    private final T value;
    private final Outcome outcome;

    Reply(T value, Outcome outcome) {
        this.value = value;
        this.outcome = outcome;
    }

    public static <T> Reply<T> fulfilled(T value) { return new Reply<>(value, Outcome.SUCCESS); }

    public static Reply<Void> acknowledged() { return fulfilled(null); }

    public static <T> Reply<T> fallback(T value, String reason, String effect) {
        return new Reply<>(value, new Outcome(Outcome.Action.FALLBACK, reason, effect, null));
    }

    public static <T> Reply<T> degraded(T value, String reason, String effect) {
        return new Reply<>(value, new Outcome(Outcome.Action.DEGRADED, reason, effect, null));
    }

    public Reply<T> withAuditId(long auditId) {
        if (outcome.getAction() == Outcome.Action.FULFILLED) {
            throw new IllegalStateException("Only a changed outcome can carry an audit ID");
        }
        return new Reply<>(value, new Outcome(outcome.getAction(), outcome.getReason(),
                outcome.getEffect(), auditId));
    }

    public T getValue() { return value; }
    public Outcome getOutcome() { return outcome; }
}
