import CStreaming
import Foundation
#if canImport(Darwin)
import Darwin
#else
import Glibc
#endif

public struct StreamingError: Error, LocalizedError, Equatable {
    public let code: Int32
    public let message: String
    public var errorDescription: String? { message }

    public init(code: Int32, message: String) {
        self.code = code
        self.message = message
    }
}

/// A peer can be called concurrently on SDK threads. It must finish before returning.
public typealias StreamingPeer = @Sendable (_ method: String, _ input: Data) throws -> Data

private final class Registration {
    let invoke: StreamingPeer
    init(_ invoke: @escaping StreamingPeer) { self.invoke = invoke }
}

private func retainPeer(_ context: UnsafeMutableRawPointer?) {
    _ = Unmanaged<Registration>.fromOpaque(context!).retain()
}

private func releasePeer(_ context: UnsafeMutableRawPointer?) {
    Unmanaged<Registration>.fromOpaque(context!).release()
}

extension Data {
    init(copying bytes: streaming_bytes) {
        if bytes.len == 0 { self.init() }
        else { self.init(bytes: bytes.data!, count: bytes.len) }
    }

    func borrowed<T>(_ body: (streaming_bytes) -> T) -> T {
        withUnsafeBytes { buffer in
            body(streaming_bytes(data: buffer.bindMemory(to: UInt8.self).baseAddress,
                                 len: buffer.count))
        }
    }
}

private func invokePeer(_ context: UnsafeMutableRawPointer?, _ method: streaming_bytes,
                        _ input: streaming_bytes, _ write: streaming_write?,
                        _ writer: UnsafeMutableRawPointer?) -> Int32 {
    let handler = Unmanaged<Registration>.fromOpaque(context!).takeUnretainedValue()
    do {
        let result = try handler.invoke(String(decoding: Data(copying: method), as: UTF8.self),
                                        Data(copying: input))
        result.borrowed { write!(writer, $0) }
        return 0
    } catch {
        let failure = error as? StreamingError ?? StreamingError(
            code: Int32(STREAMING_FAILED), message: error.localizedDescription)
        Data(failure.message.utf8).borrowed { write!(writer, $0) }
        return failure.code == 0 ? Int32(STREAMING_FAILED) : failure.code
    }
}

func receive(_ context: UnsafeMutableRawPointer?, _ value: streaming_bytes) {
    context!.assumingMemoryBound(to: Data.self).pointee = Data(copying: value)
}

func response(_ operation: (UnsafeMutableRawPointer) -> Int32) throws -> Data {
    var output = Data()
    let code = withUnsafeMutablePointer(to: &output) { operation(UnsafeMutableRawPointer($0)) }
    guard code == 0 else {
        throw StreamingError(code: code, message: String(decoding: output, as: UTF8.self))
    }
    return output
}

/// Open, call and close on one thread. Use withEndpoint to scope cleanup.
public final class StreamingEndpoint {
    public static var abiVersion: UInt32 { streaming_abi_version() }
    private var handle: OpaquePointer?
    private let owner = pthread_self()

    public init(_ domain: String, config: Data = Data(), services: [StreamingShared] = [],
                peer: StreamingPeer? = nil) throws {
        guard Self.abiVersion == UInt32(STREAMING_ABI_V1) else {
            throw StreamingError(code: Int32(STREAMING_UNSUPPORTED), message: "incompatible SDK ABI")
        }
        guard services.count <= 65 else {
            throw StreamingError(code: Int32(STREAMING_INVALID), message: "Too many services")
        }
        var opened: OpaquePointer?
        let registration = peer.map(Registration.init)
        _ = try response { writer in
            Data(domain.utf8).borrowed { name in
                config.borrowed { bytes in
                    func open(_ peer: UnsafePointer<streaming_peer>?) -> Int32 {
                        if services.isEmpty {
                            return streaming_open_v1(name, bytes, peer, &opened, receive, writer)
                        }
                        return withExtendedLifetime(services) {
                            services.map { Optional($0.handle) }.withUnsafeBufferPointer { handles in
                                streaming_open_shared_v1(name, bytes, peer, handles.baseAddress,
                                                         handles.count, &opened, receive, writer)
                            }
                        }
                    }
                    guard let registration else { return open(nil) }
                    return withExtendedLifetime(registration) {
                        var table = streaming_peer(
                            version: UInt32(STREAMING_ABI_V1),
                            size: UInt32(MemoryLayout<streaming_peer>.size),
                            context: Unmanaged.passUnretained(registration).toOpaque(),
                            invoke: invokePeer, retain: retainPeer, release: releasePeer)
                        return open(&table)
                    }
                }
            }
        }
        handle = opened
    }

    public static func withEndpoint<T>(_ domain: String, config: Data = Data(),
                                       services: [StreamingShared] = [], peer: StreamingPeer? = nil,
                                       _ body: (StreamingEndpoint) throws -> T) throws -> T {
        let endpoint = try StreamingEndpoint(domain, config: config, services: services, peer: peer)
        let result: T
        do { result = try body(endpoint) }
        catch {
            try? endpoint.close()
            throw error
        }
        try endpoint.close()
        return result
    }

    private func checkOwner() throws {
        guard pthread_equal(owner, pthread_self()) != 0 else {
            throw StreamingError(code: Int32(STREAMING_INVALID), message: "Wrong endpoint thread")
        }
    }

    func checkedHandle() throws -> OpaquePointer {
        try checkOwner()
        guard let handle else {
            throw StreamingError(code: Int32(STREAMING_INVALID), message: "Endpoint is closed")
        }
        return handle
    }

    public func call(_ method: String, _ input: Data = Data()) throws -> Data {
        let handle = try checkedHandle()
        return try response { writer in
            Data(method.utf8).borrowed { name in
                input.borrowed { streaming_call_v1(handle, name, $0, receive, writer) }
            }
        }
    }

    public func close() throws {
        try checkOwner()
        guard let handle else { return }
        let code = streaming_close_v1(handle)
        if code == 0 || code == Int32(STREAMING_PANIC) { self.handle = nil }
        if code != 0 {
            throw StreamingError(code: code, message: "Could not close endpoint")
        }
    }

    deinit { try? close() }
}
