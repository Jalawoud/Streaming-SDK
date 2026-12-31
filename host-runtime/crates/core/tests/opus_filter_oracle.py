"""Read length-prefixed synthetic Opus packets. No device or file access."""
import ctypes as C
import math
import struct
import sys

def decode(stream, size):
    lib = C.CDLL("libopus.so.0")
    lib.opus_decoder_create.argtypes = [C.c_int, C.c_int, C.POINTER(C.c_int)]
    lib.opus_decoder_create.restype = C.c_void_p
    lib.opus_decode.argtypes = [
        C.c_void_p, C.c_char_p, C.c_int, C.POINTER(C.c_int16), C.c_int, C.c_int
    ]
    lib.opus_decode.restype = C.c_int
    lib.opus_decoder_destroy.argtypes = [C.c_void_p]
    lib.opus_decoder_destroy.restype = None
    error = C.c_int()
    decoder = lib.opus_decoder_create(48000, 2, C.byref(error))
    assert decoder and not error.value
    try:
        while header := stream.read(4):
            length, = struct.unpack("<I", header)
            assert 0 < length < 4096
            data = stream.read(length)
            assert len(data) == length
            output = (C.c_int16 * (size * 2))()
            assert lib.opus_decode(decoder, data, length, output, size, 0) == size
            yield output
    finally:
        lib.opus_decoder_destroy(decoder)

def main(size, boundary):
    # Integer periods in each packet. Calculate amplitudes separately so
    # normal transport phase changes cannot cancel other packets.
    tones = [
        [complex(math.cos(p), math.sin(p))
         for p in (math.tau * f * n / 48000 for n in range(size))]
        for f in (600, 1200)
    ]
    def energy(pcm, channel, tone):
        return 2 * abs(sum(a * b for a, b in zip(pcm[channel::2], tones[tone]))) / size
    rows = [
        [energy(pcm, c, t) for c in (0, 1) for t in (0, 1)]
        for pcm in decode(sys.stdin.buffer, size)
    ]
    width = 12000 // size
    for name, end, swapped in (("filter", boundary, True), ("revoked", len(rows), False)):
        settled = rows[end - width:end]
        assert len(settled) == width
        left, cross, other, right = [sum(x) / width for x in zip(*settled)]
        print(f"{size} frames, {name}: L600/1200 {left:.0f}/{cross:.0f} "
              f"R600/1200 {other:.0f}/{right:.0f}, {width} packets")
        if swapped:
            assert min(cross, other) > 1000
            assert cross > 3 * left and other > 3 * right
        else:
            assert min(left, right) > 1000
            assert left > 3 * cross and right > 3 * other
    print(f"PASS decoded {len(rows)} synthetic stereo Opus packets, withdrawal at {boundary}")

if __name__ == "__main__":
    main(int(sys.argv[1]), int(sys.argv[2]))
