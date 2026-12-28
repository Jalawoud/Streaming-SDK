package org.streaming.portable.sdk;

import java.util.regex.Pattern;

/** A bounded application method. Each recipient verifies the interface, major, operation and grant. */
public final class Request {
    public static final int MAX_BYTES = 1024 * 1024;
    private static final Pattern NAME = Pattern.compile("[A-Za-z0-9._-]{1,128}");

    private final String interfaceId;
    private final long major;
    private final String operation;
    private final byte[] data;

    public Request(String interfaceId, long major, String operation, byte[] data) {
        if (!NAME.matcher(interfaceId).matches() || !NAME.matcher(operation).matches()
                || major < 1 || major > 0xffffffffL) {
            throw new IllegalArgumentException("Invalid method name or major version");
        }
        if (data.length > MAX_BYTES) throw new IllegalArgumentException("Request exceeds 1 MiB");
        this.interfaceId = interfaceId;
        this.major = major;
        this.operation = operation;
        this.data = data.clone();
    }

    public String getInterfaceId() { return interfaceId; }
    public long getMajor() { return major; }
    public String getOperation() { return operation; }
    public byte[] getData() { return data.clone(); }

    public boolean matches(String id, long version, String method) {
        return interfaceId.equals(id) && major == version && operation.equals(method);
    }
}
