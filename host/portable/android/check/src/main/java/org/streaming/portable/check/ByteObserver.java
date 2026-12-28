package org.streaming.portable.check;

import org.streaming.portable.sdk.Media;
import org.streaming.portable.sdk.Plugin;
import org.streaming.portable.sdk.Reply;
import org.streaming.portable.sdk.StreamInfo;

// R8 must preserve the method identity used to discover Java plugins' overrides.
final class ByteObserver implements Plugin {
    Media.Plane borrowed;
    int seen;

    @Override public Reply<Void> observe(StreamInfo stream, Media media) {
        borrowed = media.getPlane(0);
        if (media.getKind() != Media.Kind.OPUS || borrowed.getSize() != 2) {
            throw new AssertionError("Unexpected media layout");
        }
        seen = borrowed.read(1);
        return Reply.acknowledged();
    }
}
