#if canImport(CoreVideo)
import CoreVideo

private extension MediaInfo {
    static func pixelBuffer(_ buffer: CVPixelBuffer) throws -> Kind {
        let format: PixelFormat
        switch CVPixelBufferGetPixelFormatType(buffer) {
        case kCVPixelFormatType_32RGBA: format = .rgba8
        case kCVPixelFormatType_32BGRA: format = .bgra8
        case kCVPixelFormatType_64RGBAHalf: format = .rgba16Float
        case kCVPixelFormatType_420YpCbCr8Planar,
             kCVPixelFormatType_420YpCbCr8PlanarFullRange: format = .i420
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
             kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: format = .nv12
        case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
             kCVPixelFormatType_420YpCbCr10BiPlanarFullRange: format = .p010
        default:
            throw StreamingError(.unsupported, reason: "The pixel format has no portable mapping",
                                 effect: "This pixel buffer was not observed")
        }
        guard let width = UInt32(exactly: CVPixelBufferGetWidth(buffer)),
              let height = UInt32(exactly: CVPixelBufferGetHeight(buffer)) else {
            throw StreamingError.invalidRequest
        }
        return .raw(width: width, height: height, format: format, storage: .cvPixelBuffer)
    }
}

extension PluginHost {
    /// The caller must complete any in-flight writes before sharing the buffer.
    @discardableResult
    public func observe(
        _ buffer: CVPixelBuffer, for stream: StreamInfo, sequence: UInt64, timestampNS: UInt64 = 0
    ) throws -> Outcome {
        try withExtendedLifetime(buffer) {
            try submitMedia(for: stream) {
                let info = try MediaInfo(MediaInfo.pixelBuffer(buffer), sequence: sequence,
                                         timestampNS: timestampNS)
                let address = Unmanaged.passUnretained(buffer).toOpaque()
                return (info, [.init(handle: UInt64(UInt(bitPattern: address)))])
            }
        }
    }
}

extension Plugin {
    /// Accept only ready-to-read CVPixelBuffers supplied by a trusted host.
    /// Complete reads synchronously. Do not retain the buffer or modify it.
    public static func pixelBuffers(
        _ read: @escaping @Sendable (StreamInfo, MediaInfo, CVPixelBuffer) throws -> Outcome
    ) -> Observe {
        { stream, info, visit in
            guard case .raw(_, _, _, .cvPixelBuffer) = info.kind else {
                throw StreamingError(.unsupported, reason: "The observer requires a CVPixelBuffer",
                                     effect: "No video frame was inspected")
            }
            var result: Outcome?
            try visit { plane in
                guard let address = UInt(exactly: plane.handle),
                      let pointer = UnsafeRawPointer(bitPattern: address) else {
                    throw StreamingError.invalidRequest
                }
                let buffer = Unmanaged<CVPixelBuffer>.fromOpaque(pointer).takeUnretainedValue()
                guard try MediaInfo.pixelBuffer(buffer) == info.kind else {
                    throw StreamingError.invalidRequest
                }
                result = try read(stream, info, buffer)
            }
            guard let result else { throw StreamingError.invalidRequest }
            return result
        }
    }
}
#endif
