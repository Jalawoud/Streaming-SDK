package org.streaming.portable.sdk;

import java.nio.ByteBuffer;

/**
 * A read-only media observation. Keep the source buffer and all native handles
 * alive and unchanged while observing. Never retain or close borrowed handles.
 */
public final class Media {
    public enum Kind { RAW_VIDEO, CODED_VIDEO, OPUS }
    public enum Storage { CPU, DMABUF, D3D11, CV_PIXEL_BUFFER, AHARDWAREBUFFER }
    public enum PixelFormat {
        RGBA8, BGRA8, RGB10A2, BGR10A2, RGBA16_FLOAT, NV12, P010, I420, I444, I420P10, I444P10
    }

    /** A plane offers scoped reads, never a retainable direct view of callback-owned memory. */
    public static final class Plane {
        private final Storage storage;
        private final long handle;
        private final long offset;
        private final long stride;
        private final int acquireFence;
        private final Thread owner;
        private boolean expired;
        private ByteBuffer bytes;

        private Plane(Storage storage, ByteBuffer bytes, long handle, long offset, long stride, int fence, Thread owner) {
            this.storage = storage;
            this.bytes = bytes;
            this.handle = handle;
            this.offset = offset;
            this.stride = stride;
            this.acquireFence = fence;
            this.owner = owner;
        }

        /** Use the direct buffer's remaining range, including any per-row padding. */
        public static Plane cpu(ByteBuffer buffer, long stride) {
            if (!buffer.isDirect()) throw new IllegalArgumentException("A direct buffer is required");
            return new Plane(Storage.CPU, buffer.slice().asReadOnlyBuffer(), 0, 0, u32(stride), -1, null);
        }

        /** An acquire fence of -1 means none. Wait for any supplied fence before reading. */
        public static Plane dmaBuf(int fd, long offset, long stride, int acquireFence) {
            return new Plane(Storage.DMABUF, null, fd, offset, u32(stride), acquireFence, null);
        }

        private void checkScope() {
            if ((owner != null && Thread.currentThread() != owner) || expired) {
                throw new IllegalStateException("A borrowed plane is only valid during its callback on its thread");
            }
        }

        private ByteBuffer data() {
            checkScope();
            if (bytes == null) throw new IllegalStateException("This plane is a native resource");
            return bytes;
        }

        // Platform wrappers may convert handles only from live native callbacks.
        long borrowedHandle() {
            checkScope();
            if (owner == null) throw new IllegalStateException("A borrowed handle requires a media callback");
            return handle;
        }

        public long getHandle() { checkScope(); return handle; }
        public long getOffset() { checkScope(); return offset; }
        public long getStride() { checkScope(); return stride; }
        public int getAcquireFence() { checkScope(); return acquireFence; }
        public int getSize() { checkScope(); return bytes == null ? 0 : bytes.remaining(); }
        public byte read(int index) { return data().get(index); }

        /** Copy only when the application needs to retain bytes beyond this callback. */
        public void copyTo(int start, byte[] target, int offset, int length) {
            ByteBuffer source = data().duplicate();
            source.position(start);
            source.get(target, offset, length);
        }
    }

    private static final int HEADER = 9;
    private static final int PLANE_FIELDS = 4;
    private final long[] fields;
    private final Plane[] planes;

    private static long u32(long value) {
        if (value < 0 || value > 0xffffffffL) throw new IllegalArgumentException("Expected uint32");
        return value;
    }

    private Media(long[] fields, Plane[] planes) {
        if (planes.length == 0 || planes.length > 4) throw new IllegalArgumentException("Expected 1 to 4 planes");
        this.fields = fields;
        this.planes = planes.clone();
    }

    public static Media opus(long sequence, long timestampNs, ByteBuffer data) {
        return new Media(new long[] {3, 1, sequence, timestampNs, 0, 0, 0, 0, 0},
                new Plane[] {Plane.cpu(data, 0)});
    }

    public static Media codedVideo(long sequence, long timestampNs, StreamInfo.Codec codec,
                                   boolean keyframe, boolean afterInvalidation, ByteBuffer data) {
        int flags = (keyframe ? 1 : 0) | (afterInvalidation ? 2 : 0);
        return new Media(new long[] {2, 1, sequence, timestampNs, 0, 0, codec.ordinal() + 1, flags, 0},
                new Plane[] {Plane.cpu(data, 0)});
    }

    public static Media rawVideo(long sequence, long timestampNs, long width, long height,
                                 PixelFormat format, Plane... planes) {
        return new Media(new long[] {1, 1, sequence, timestampNs, u32(width), u32(height),
                format.ordinal() + 1, 0, 0}, planes);
    }

    public static Media dmaBuf(long sequence, long timestampNs, long width, long height,
                               long drmFourcc, long modifier, Plane... planes) {
        return new Media(new long[] {1, 2, sequence, timestampNs, u32(width), u32(height),
                u32(drmFourcc), 0, modifier}, planes);
    }

    /** Borrow a D3D11, CVPixelBuffer or AHardwareBuffer handle. Only D3D11 takes a subresource. */
    public static Media surface(long sequence, long timestampNs, long width, long height, PixelFormat format,
                                Storage storage, long handle, long subresource) {
        if (storage == Storage.CPU || storage == Storage.DMABUF) {
            throw new IllegalArgumentException("Use rawVideo or dmaBuf for planar sources");
        }
        return new Media(new long[] {1, storage.ordinal() + 1, sequence, timestampNs, u32(width), u32(height),
                format.ordinal() + 1, 0, 0}, new Plane[] {new Plane(storage, null, handle, subresource, 0, -1, null)});
    }

    public Kind getKind() { return Kind.values()[(int)fields[0] - 1]; }
    public Storage getStorage() { return Storage.values()[(int)fields[1] - 1]; }
    public long getSequence() { return fields[2]; }
    public long getTimestampNs() { return fields[3]; }
    public long getWidth() { return fields[4]; }
    public long getHeight() { return fields[5]; }
    public PixelFormat getPixelFormat() {
        return getKind() == Kind.RAW_VIDEO && getStorage() != Storage.DMABUF
                ? PixelFormat.values()[(int)fields[6] - 1] : null;
    }
    public StreamInfo.Codec getCodec() {
        return getKind() == Kind.CODED_VIDEO ? StreamInfo.Codec.values()[(int)fields[6] - 1] : null;
    }
    public long getDrmFourcc() { return getStorage() == Storage.DMABUF ? fields[6] : 0; }
    public boolean isKeyframe() { return (fields[7] & 1) != 0; }
    public boolean isAfterInvalidation() { return (fields[7] & 2) != 0; }
    public long getModifier() { return fields[8]; }
    public int getPlaneCount() { return planes.length; }
    public Plane getPlane(int index) { return planes[index]; }

    Reply<Void> send(long host, StreamInfo stream) {
        long[] descriptor = new long[HEADER + PLANE_FIELDS * planes.length];
        System.arraycopy(fields, 0, descriptor, 0, HEADER);
        ByteBuffer[] buffers = new ByteBuffer[planes.length];
        for (int i = 0; i < planes.length; i++) {
            int start = HEADER + PLANE_FIELDS * i;
            Plane p = planes[i];
            p.checkScope();
            if (p.storage.ordinal() + 1 != fields[1]) {
                throw new SdkException(SdkException.Status.INVALID, "The plane uses a different storage type",
                        "The host did not send this media sample to the plugin");
            }
            descriptor[start] = p.handle;
            descriptor[start + 1] = p.offset;
            descriptor[start + 2] = p.stride;
            descriptor[start + 3] = p.acquireFence;
            buffers[i] = p.bytes;
        }
        Bridge.Packet packet = new Bridge.Packet();
        Bridge.observe(host, stream.nativeValues(), descriptor, buffers, packet.meta, packet.body);
        return packet.acknowledgment();
    }

    static Media borrow(long[] descriptor, ByteBuffer[] buffers) {
        Storage storage = Storage.values()[(int) descriptor[1] - 1];
        Plane[] planes = new Plane[buffers.length];
        for (int i = 0; i < planes.length; i++) {
            int start = HEADER + PLANE_FIELDS * i;
            ByteBuffer data = buffers[i] == null ? null : buffers[i].asReadOnlyBuffer();
            planes[i] = new Plane(storage, data, descriptor[start], descriptor[start + 1], descriptor[start + 2],
                    (int)descriptor[start + 3], Thread.currentThread());
        }
        return new Media(descriptor, planes);
    }

    void expire() {
        for (Plane p : planes) {
            p.expired = true;
            p.bytes = null;
        }
    }
}
