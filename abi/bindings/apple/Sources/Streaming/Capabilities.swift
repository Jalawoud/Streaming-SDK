import CStreaming
import Foundation

/// An opaque reference that may be passed to a new endpoint on any thread.
/// The C ABI permits simultaneous opens and release on the final owner's thread.
public final class StreamingShared: @unchecked Sendable {
    let handle: OpaquePointer
    fileprivate init(_ handle: OpaquePointer) { self.handle = handle }
    deinit { streaming_release_shared_v1(handle) }
}

private final class PinnedBytes {
    let address: UnsafeMutablePointer<UInt8>

    init(_ data: Data) {
        address = .allocate(capacity: max(1, data.count))
        data.copyBytes(to: address, count: data.count)
    }

    deinit { address.deallocate() }
}

private func retainResource(_ pointer: UnsafeMutableRawPointer?) {
    _ = Unmanaged<AnyObject>.fromOpaque(pointer!).retain()
}

private func releaseResource(_ pointer: UnsafeMutableRawPointer?) {
    Unmanaged<AnyObject>.fromOpaque(pointer!).release()
}

extension StreamingEndpoint {
    public func share(_ name: String) throws -> StreamingShared {
        let handle = try checkedHandle()
        var shared: OpaquePointer?
        _ = try response { writer in
            Data(name.utf8).borrowed { streaming_share_v1(handle, $0, &shared, receive, writer) }
        }
        return StreamingShared(shared!)
    }

    /// Make an independent copy, pinned until the SDK releases its last registration.
    public func bindBytes(_ name: String, _ bytes: Data) throws {
        let pin = PinnedBytes(bytes)
        try unsafeBindNative(name, kind: "bytes", address: pin.address, length: bytes.count, owner: pin)
    }

    /// Trusted native integrations only. The owner must keep the address, layout and
    /// synchronization valid until released, possibly on another thread after close.
    public func unsafeBindNative(_ name: String, kind: String, address: UnsafeRawPointer,
                                 length: Int, owner: AnyObject) throws {
        let handle = try checkedHandle()
        guard length >= 0 else {
            throw StreamingError(code: Int32(STREAMING_INVALID), message: "Negative resource length")
        }
        _ = try response { writer in
            withExtendedLifetime(owner) {
                Data(name.utf8).borrowed { key in
                    Data(kind.utf8).borrowed { type in
                        var resource = streaming_resource(
                            version: UInt32(STREAMING_ABI_V1),
                            size: UInt32(MemoryLayout<streaming_resource>.size),
                            kind: type, address: address, len: length,
                            context: Unmanaged.passUnretained(owner).toOpaque(),
                            retain: retainResource, release: releaseResource)
                        return streaming_bind_v1(handle, key, &resource, receive, writer)
                    }
                }
            }
        }
    }

    public func unbind(_ name: String) throws {
        let handle = try checkedHandle()
        _ = try response { writer in
            Data(name.utf8).borrowed { streaming_bind_v1(handle, $0, nil, receive, writer) }
        }
    }

    /// Copy bytes from the peer callback's current view.
    public static func viewBytes(_ name: String) throws -> Data {
        try withUnsafeNativeView(name, kind: "bytes") { address, count in
            count == 0 ? Data() : Data(bytes: address!, count: count)
        }
    }

    /// Trusted native integrations only. Never save, share or close the borrowed address.
    /// Finish all use and synchronization in body before returning to the peer.
    public static func withUnsafeNativeView<T>(_ name: String, kind: String,
        _ body: (UnsafeRawPointer?, Int) throws -> T) throws -> T {
        var view = streaming_view()
        let code = Data(name.utf8).borrowed { key in
            Data(kind.utf8).borrowed { streaming_view_v1(key, $0, &view) }
        }
        guard code == 0 else { throw StreamingError(code: code, message: "Unavailable borrowed view") }
        guard view.len >= 0, view.len == 0 || view.address != nil else {
            throw StreamingError(code: Int32(STREAMING_INVALID), message: "Invalid view")
        }
        return try body(view.address, view.len)
    }

    /// Invoke a service explicitly granted for this synchronous peer callback.
    public static func service(_ method: String, _ input: Data = Data()) throws -> Data {
        try response { writer in
            Data(method.utf8).borrowed { name in
                input.borrowed { streaming_service_v1(name, $0, receive, writer) }
            }
        }
    }
}
