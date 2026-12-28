package org.streaming.portable.sdk;

import java.nio.charset.StandardCharsets;

/** The decision for one operation. Diagnostics use log-safe single lines. */
public final class Outcome implements java.io.Serializable {
    private static final long serialVersionUID = 1L;

    public enum Action {
        FULFILLED, FALLBACK, DEGRADED, FAILURE
    }

    static final Outcome SUCCESS = new Outcome(Action.FULFILLED, "", "", null);

    private final Action action;
    private final String reason;
    private final String effect;
    private final Long auditId;

    Outcome(Action action, String reason, String effect, Long auditId) {
        if (action != Action.FULFILLED && (!valid(reason) || !valid(effect))) {
            throw new SdkException(SdkException.Status.CONTRACT,
                    "An operation had no valid explanation", "The plugin result was discarded", auditId);
        }
        this.action = action;
        this.reason = reason;
        this.effect = effect;
        this.auditId = auditId;
    }

    private static boolean valid(String value) {
        if (value == null || value.trim().isEmpty() || value.length() > 255) return false;
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            if (Character.isISOControl(c) || c == '\u2028' || c == '\u2029') return false;
        }
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        return bytes.length <= 255 && value.equals(new String(bytes, StandardCharsets.UTF_8));
    }

    public Action getAction() { return action; }
    public String getReason() { return reason; }
    public String getEffect() { return effect; }
    /** The unsigned audit ID's original bits, or null if the host did not assign one. */
    public Long getAuditId() { return auditId; }
}
