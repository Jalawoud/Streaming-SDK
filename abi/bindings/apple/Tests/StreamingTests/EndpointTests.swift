import Foundation
import Streaming
import XCTest

final class EndpointTests: XCTestCase {
    private final class Token: Sendable {}

    func testBridge() throws {
        XCTAssertEqual(StreamingEndpoint.abiVersion, 1)
        XCTAssertThrowsError(try StreamingEndpoint("unknown.domain"))
        weak var observed: Token?
        func open() throws -> StreamingEndpoint {
            let token = Token()
            observed = token
            return try StreamingEndpoint(StreamingCatalog.DOMAIN_BRIDGE) { method, data in
                withExtendedLifetime(token) {}
                XCTAssertEqual(method, "invoke")
                if data.isEmpty { throw StreamingError(code: 2, message: "empty") }
                return Data(data.reversed())
            }
        }
        let endpoint = try open()
        XCTAssertNotNil(observed)
        let sample = Data([0, 255, 42])
        XCTAssertEqual(try endpoint.call("echo", sample), sample)
        XCTAssertEqual(try endpoint.call("echo"), Data())
        XCTAssertEqual(try endpoint.call("invoke", sample), Data(sample.reversed()))
        XCTAssertThrowsError(try endpoint.call("invoke")) {
            XCTAssertEqual($0 as? StreamingError, StreamingError(code: 2, message: "empty"))
        }
        try endpoint.close()
        XCTAssertNil(observed)
        try endpoint.close()
        XCTAssertThrowsError(try endpoint.call("echo"))
    }

    func testReentrantCloseLeavesHandleLive() throws {
        // The synchronous bridge always invokes this callback on the calling thread.
        final class Owner: @unchecked Sendable { weak var endpoint: StreamingEndpoint? }
        let owner = Owner()
        let endpoint = try StreamingEndpoint("bridge") { _, data in
            guard let current = owner.endpoint else { throw StreamingError(code: 2, message: "missing") }
            do {
                try current.close()
                XCTFail("reentrant close succeeded")
            } catch {
                XCTAssertEqual((error as? StreamingError)?.code, 4)
            }
            return data
        }
        owner.endpoint = endpoint
        let sample = Data([42])
        XCTAssertEqual(try endpoint.call("invoke", sample), sample)
        XCTAssertEqual(try endpoint.call("echo", sample), sample)
        try endpoint.close()
    }

    private func payload(_ field: Substring) throws -> Data {
        if field == "@empty" { return Data() }
        if !field.hasPrefix("@hex:") { return Data(field.utf8) }
        var digits = field.dropFirst(5)
        var result = Data()
        while !digits.isEmpty {
            XCTAssertGreaterThanOrEqual(digits.count, 2)
            result.append(try XCTUnwrap(UInt8(digits.prefix(2), radix: 16)))
            digits = digits.dropFirst(2)
        }
        return result
    }

    func testSharedVectors() throws {
        guard let path = ProcessInfo.processInfo.environment["STREAMING_VECTORS"] else { return }
        let vectors = try String(contentsOfFile: path, encoding: .utf8)
        let rows = vectors.split(whereSeparator: \.isNewline)
        XCTAssertFalse(rows.isEmpty)
        for (index, row) in rows.enumerated() {
            let fields = row.split(separator: "\t", omittingEmptySubsequences: false)
            guard fields.count == 5, fields.allSatisfy({ !$0.isEmpty && $0.utf8.allSatisfy { $0 < 128 } }) else {
                return XCTFail("Malformed vector \(index + 1)")
            }
            let result = try StreamingEndpoint.withEndpoint(String(fields[0]), config: Data(fields[1].utf8)) {
                try $0.call(String(fields[2]), payload(fields[3]))
            }
            XCTAssertEqual(result, try payload(fields[4]), "Vector \(index + 1) \(fields[0]).\(fields[2])")
        }
        print("Swift passed \(rows.count) shared vectors")
    }

    func testState() throws {
        try XCTSkipIf(ProcessInfo.processInfo.environment["STREAMING_TEST_STATE"] == "0",
                      "Host state domain is not linked")
        try StreamingEndpoint.withEndpoint("state", config: Data("{}".utf8)) { state in
            let write = Data(#"{"area":"temporary","name":"x","data":[0,255,42]}"#.utf8)
            let read = Data(#"{"area":"temporary","name":"x"}"#.utf8)
            let invalid = Data(#"{"area":"temporary","name":"../x"}"#.utf8)
            XCTAssertEqual(try state.call("files.write", write), Data("null".utf8))
            XCTAssertThrowsError(try state.call("files.read", invalid))
            XCTAssertEqual(try state.call("files.read", read), Data("[0,255,42]".utf8))
        }
    }
}
