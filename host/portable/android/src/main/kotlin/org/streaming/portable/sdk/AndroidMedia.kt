@file:JvmName("AndroidMedia")

package org.streaming.portable.sdk

import android.hardware.HardwareBuffer
import java.util.function.Consumer

private fun HardwareBuffer.pixelLayout(): Media.PixelFormat {
    require(!isClosed) { "The HardwareBuffer is closed" }
    require(layers == 1) { "Only a single-layer HardwareBuffer can be observed" }
    require(usage and HardwareBuffer.USAGE_PROTECTED_CONTENT == 0L) {
        "Protected content cannot be observed"
    }
    return when (format) {
        HardwareBuffer.RGBA_8888 -> Media.PixelFormat.RGBA8
        HardwareBuffer.RGBA_FP16 -> Media.PixelFormat.RGBA16_FLOAT
        HardwareBuffer.RGBA_1010102 -> Media.PixelFormat.RGB10A2
        else -> throw IllegalArgumentException("Unsupported HardwareBuffer format")
    }
}

/**
 * Offer one ready, single-layer, unprotected RGBA buffer to an authorized observer.
 * Keep it open and unchanged through return. The caller owns the original reference.
 */
fun Host.observeHardwareBuffer(
    stream: StreamInfo, sequence: Long, timestampNs: Long, buffer: HardwareBuffer
): Reply<Void> {
    val format = buffer.pixelLayout()
    val width = buffer.width.toLong()
    val height = buffer.height.toLong()
    val handle = acquire(buffer)
    check(handle != 0L) { "Could not acquire the HardwareBuffer" }
    return try {
        observe(stream, Media.surface(sequence, timestampNs, width, height, format,
                Media.Storage.AHARDWAREBUFFER, handle, 0))
    } finally {
        release(handle)
    }
}

/**
 * The trusted host must supply a valid AHardwareBuffer pointer and keep it live
 * through the observation. Honor usage flags and complete all reads synchronously.
 * The Java view closes before this function returns. Never retain or close it.
 */
fun Media.withHardwareBuffer(reader: Consumer<HardwareBuffer>) {
    require(storage == Media.Storage.AHARDWAREBUFFER) { "This media has no HardwareBuffer" }
    val handle = getPlane(0).borrowedHandle()
    val view = checkNotNull(wrap(handle)) { "Could not wrap the HardwareBuffer" }
    view.use {
        require(it.pixelLayout() == pixelFormat && it.width.toLong() == width && it.height.toLong() == height) {
            "The HardwareBuffer does not match the host's media description"
        }
        reader.accept(it)
    }
}

private external fun acquire(buffer: HardwareBuffer): Long
private external fun release(handle: Long)
private external fun wrap(handle: Long): HardwareBuffer?
