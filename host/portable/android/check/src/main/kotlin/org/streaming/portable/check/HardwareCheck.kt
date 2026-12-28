package org.streaming.portable.check

import android.hardware.HardwareBuffer
import org.streaming.portable.sdk.*

// Run only on Android with the framework and a working graphics allocator.
fun checkHardwareBuffer(stream: StreamInfo) {
    var view: HardwareBuffer? = null
    val observer = plugin {
        onObserve { _, media ->
            check(media.pixelFormat == Media.PixelFormat.RGBA8)
            media.withHardwareBuffer { borrowed ->
                check(borrowed.width == 16 && borrowed.height == 16 && !borrowed.isClosed)
                view = borrowed
                if (media.sequence == 1L) error("Simulated read failure")
            }
            Reply.acknowledged()
        }
    }
    HardwareBuffer.create(16, 16, HardwareBuffer.RGBA_8888, 1, HardwareBuffer.USAGE_CPU_READ_OFTEN)
        .use { original ->
            observer.withHost { host ->
                val failure = runCatching { host.observeHardwareBuffer(stream, 1, 0, original) }
                check(failure.exceptionOrNull() is SdkException)
                check(view?.isClosed == true && !original.isClosed)
                view = null
                host.observeHardwareBuffer(stream, 2, 0, original)
                check(view?.isClosed == true && !original.isClosed)
            }
        }
}
