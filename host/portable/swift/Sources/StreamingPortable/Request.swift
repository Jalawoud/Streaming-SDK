import CStreamingPortable
import Foundation

/// An application-defined method. Check all three identifiers and the caller's
/// grants before doing any work. The runtime enforces size and syntax only.
public struct Request: Equatable, Sendable {
    public static let maximumBytes = Int(VS_MAX_BYTES)

    public let interfaceID: String
    public let major: UInt32
    public let operation: String
    public let data: Data

    public init(_ interfaceID: String, major: UInt32, operation: String, data: Data = Data()) {
        self.interfaceID = interfaceID
        self.major = major
        self.operation = operation
        self.data = data
    }

    private func validate() throws {
        func identifier(_ value: String) -> Bool {
            (1...128).contains(value.utf8.count) && value.utf8.allSatisfy { byte in
                switch byte {
                case 65...90, 97...122, 48...57, 45, 46, 95: return true
                default: return false
                }
            }
        }
        guard major != 0, identifier(interfaceID), identifier(operation) else {
            throw StreamingError.invalidRequest
        }
        guard data.count <= Self.maximumBytes else { throw StreamingError.limit }
    }

    init(_ input: vs_request) throws {
        guard let id = input.interface_id, let method = input.operation,
              (0...Self.maximumBytes).contains(input.size),
              input.data != nil || input.size == 0 else {
            throw StreamingError.invalidRequest
        }
        self.init(
            String(cString: id), major: input.major, operation: String(cString: method),
            data: input.data.map { Data(bytes: $0, count: input.size) } ?? Data())
        try validate()
    }

    /// Keep the borrowed strings and bytes alive until the synchronous invocation returns.
    func dispatch(
        capacity: Int,
        _ invoke: (UnsafePointer<vs_request>, UnsafeMutablePointer<UInt8>?,
                   UnsafeMutablePointer<Int>, UnsafeMutablePointer<vs_outcome>) -> Int32
    ) throws -> Reply<Data> {
        try validate()
        guard (0...Self.maximumBytes).contains(capacity) else { throw StreamingError.limit }
        var written = -1
        var result = vs_outcome()
        var output = Data(count: capacity)
        let status = interfaceID.withCString { id in
            operation.withCString { method in
                data.withUnsafeBytes { bytes in
                    var request = vs_request(
                        interface_id: id, operation: method, major: major,
                        data: bytes.bindMemory(to: UInt8.self).baseAddress, size: bytes.count)
                    return output.withUnsafeMutableBytes { buffer in
                        invoke(&request, buffer.bindMemory(to: UInt8.self).baseAddress,
                               &written, &result)
                    }
                }
            }
        }
        let outcome = try decode(status, result)
        guard (0...capacity).contains(written) else {
            throw StreamingError.invalidReply.carrying(outcome.receipt)
        }
        output.count = written
        return Reply(output, outcome: outcome)
    }

    func call(_ services: UnsafePointer<vs_services>?) throws -> Reply<Data> {
        guard let services, let invoke = services.pointee.invoke else {
            throw StreamingError(.unsupported, reason: "No host service was provided",
                                 effect: "The plugin cannot perform this service call")
        }
        return try dispatch(capacity: Self.maximumBytes) { request, output, written, outcome in
            invoke(services.pointee.context, request, output, Self.maximumBytes, written, outcome)
        }
    }
}
