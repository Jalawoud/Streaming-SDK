import CStreamingPortable
import Foundation

/// Operations a registered plugin implements. This does not grant permission to
/// share a stream or invoke an application-defined method.
public struct Capabilities: OptionSet, Sendable {
    public let rawValue: UInt32
    public init(rawValue: UInt32) { self.rawValue = rawValue }

    public static let prepare = Self(rawValue: UInt32(VS_CAP_PREPARE))
    public static let event = Self(rawValue: UInt32(VS_CAP_EVENT))
    public static let invoke = Self(rawValue: UInt32(VS_CAP_INVOKE))
    public static let observe = Self(rawValue: UInt32(VS_CAP_OBSERVE))
}

/// Value metadata. The bytes and native handles are borrowed separately.
public struct MediaInfo: Equatable, Sendable {
    public enum PixelFormat: UInt32, Sendable {
        case rgba8 = 1, bgra8, rgb10a2, bgr10a2, rgba16Float
        case nv12, p010, i420, i444, i420p10, i444p10
    }

    public enum Storage: UInt32, Sendable {
        case cpu = 1, d3d11 = 3, cvPixelBuffer, aHardwareBuffer
    }

    public enum Kind: Equatable, Sendable {
        case raw(width: UInt32, height: UInt32, format: PixelFormat, storage: Storage = .cpu)
        case dmaBuffer(width: UInt32, height: UInt32, fourCC: UInt32, modifier: UInt64)
        case codedVideo(codec: StreamInfo.Codec, keyframe: Bool = false, afterInvalidation: Bool = false)
        case opus
    }

    public let kind: Kind
    public let sequence: UInt64
    public let timestampNS: UInt64

    public init(_ kind: Kind, sequence: UInt64, timestampNS: UInt64 = 0) {
        self.kind = kind
        self.sequence = sequence
        self.timestampNS = timestampNS
    }

    init(_ media: vs_media) throws {
        let kind: Kind
        switch Int32(exactly: media.kind) {
        case VS_RAW_VIDEO where media.storage == VS_DMABUF:
            kind = .dmaBuffer(width: media.width, height: media.height,
                              fourCC: media.format, modifier: media.modifier)
        case VS_RAW_VIDEO:
            guard let format = PixelFormat(rawValue: media.format),
                  let storage = Storage(rawValue: media.storage) else {
                throw StreamingError.invalidRequest
            }
            kind = .raw(width: media.width, height: media.height, format: format, storage: storage)
        case VS_CODED_VIDEO:
            guard let codec = StreamInfo.Codec(rawValue: media.format) else {
                throw StreamingError.invalidRequest
            }
            kind = .codedVideo(codec: codec, keyframe: media.flags & UInt32(VS_KEYFRAME) != 0,
                               afterInvalidation: media.flags & UInt32(VS_AFTER_INVALIDATION) != 0)
        case VS_OPUS: kind = .opus
        default: throw StreamingError.invalidRequest
        }
        self.init(kind, sequence: media.sequence, timestampNS: media.timestamp_ns)
    }

    var native: vs_media {
        var media = vs_media()
        media.sequence = sequence
        media.timestamp_ns = timestampNS
        media.storage = UInt32(VS_CPU)
        switch kind {
        case let .raw(width, height, format, storage):
            media.kind = UInt32(VS_RAW_VIDEO)
            media.width = width
            media.height = height
            media.format = format.rawValue
            media.storage = storage.rawValue
        case let .dmaBuffer(width, height, fourCC, modifier):
            media.kind = UInt32(VS_RAW_VIDEO)
            media.width = width
            media.height = height
            media.format = fourCC
            media.storage = UInt32(VS_DMABUF)
            media.modifier = modifier
        case let .codedVideo(codec, keyframe, afterInvalidation):
            media.kind = UInt32(VS_CODED_VIDEO)
            media.format = codec.rawValue
            if keyframe { media.flags |= UInt32(VS_KEYFRAME) }
            if afterInvalidation { media.flags |= UInt32(VS_AFTER_INVALIDATION) }
        case .opus:
            media.kind = UInt32(VS_OPUS)
        }
        return media
    }
}

/// A synchronous, non-owning view. Do not retain, modify, release or schedule
/// later work on the bytes, native handle or fence. Honor DMA-BUF acquire
/// fences and modifiers before reading native resources.
public struct UnsafeMediaPlane {
    let native: vs_plane
    // Empty bytes and a borrowed DMA-BUF at fd 0 have identical raw fields.
    let isBytes: Bool

    public init(bytes: UnsafeRawBufferPointer, stride: UInt32 = 0) {
        isBytes = true
        native = vs_plane(data: bytes.bindMemory(to: UInt8.self).baseAddress, size: bytes.count,
                          handle: 0, offset: 0, stride: stride, acquire_fence: -1)
    }

    public init(handle: UInt64, offset: UInt64 = 0, stride: UInt32 = 0, acquireFence: Int32 = -1) {
        isBytes = false
        native = vs_plane(data: nil, size: 0, handle: handle, offset: offset,
                          stride: stride, acquire_fence: acquireFence)
    }

    init(_ plane: vs_plane) throws {
        guard plane.size >= 0, plane.data != nil || plane.size == 0 else {
            throw StreamingError.invalidRequest
        }
        isBytes = plane.data != nil
        native = plane
    }

    public var bytes: UnsafeRawBufferPointer {
        UnsafeRawBufferPointer(start: native.data, count: native.size)
    }
    public var stride: UInt32 { native.stride }
    public var handle: UInt64 { native.handle }
    public var offset: UInt64 { native.offset }
    public var acquireFence: Int32 { native.acquire_fence }
}

extension PluginHost {
    /// Keep all referenced buffers, surfaces and fences live through the call.
    /// The runtime validates the descriptor layout before invoking the plugin.
    @discardableResult
    public func observe(
        _ info: MediaInfo, for stream: StreamInfo, planes: [UnsafeMediaPlane]
    ) throws -> Outcome {
        try submitMedia(for: stream) { (info, planes) }
    }

    func submitMedia(
        for stream: StreamInfo, source: () throws -> (MediaInfo, [UnsafeMediaPlane])
    ) throws -> Outcome {
        try perform(.observe) { handle in
            let (info, planes) = try source()
            var media = info.native
            guard (1...Int(VS_MAX_PLANES)).contains(planes.count),
                  planes.allSatisfy({ $0.isBytes == (media.storage == VS_CPU) }) else {
                throw StreamingError.invalidRequest
            }
            var input = stream.native
            var outcome = vs_outcome()
            let status = planes.map(\.native).withUnsafeBufferPointer { buffer in
                media.planes = buffer.baseAddress
                media.plane_count = buffer.count
                return vs_observe(handle, &input, &media, &outcome)
            }
            return Reply((), outcome: try decode(status, outcome))
        }.outcome
    }

    /// Pass a packet or single-plane image without serializing the data.
    @discardableResult
    public func observe(
        _ info: MediaInfo, for stream: StreamInfo, data: Data, stride: UInt32 = 0
    ) throws -> Outcome {
        try data.withUnsafeBytes { bytes in
            try observe(info, for: stream, planes: [.init(bytes: bytes, stride: stride)])
        }
    }
}
