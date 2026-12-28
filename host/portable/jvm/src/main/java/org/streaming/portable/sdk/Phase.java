package org.streaming.portable.sdk;

/** Session and application notifications in ABI version 1 order. */
public enum Phase {
    PREPARING, ACTIVATED, CONNECTED, PAUSED, ABORTED, ENDED,
    APP_STARTING, APP_RUNNING, APP_LAUNCH_FAILED, APP_STATUS_UNAVAILABLE,
    APP_EXITED, APP_UNSUCCESSFUL_EXIT, APP_RETIRING
}
