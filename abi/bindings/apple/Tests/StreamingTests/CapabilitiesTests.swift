import Foundation
import Streaming
import XCTest

final class CapabilitiesTests: XCTestCase {
    func testBindingAndIndependentLifetime() throws {
        let endpoint = try StreamingEndpoint("bridge")
        let key = Data("blob".utf8)
        XCTAssertThrowsError(try endpoint.call("resource", key))

        final class Owner {
            let data = NSData(data: Data([0, 255, 42]))
        }
        weak var observed: Owner?
        do {
            let owner = Owner()
            observed = owner
            try endpoint.unsafeBindNative("blob", kind: "bytes", address: owner.data.bytes,
                                          length: owner.data.length, owner: owner)
            XCTAssertThrowsError(try endpoint.unsafeBindNative("blob", kind: "bad kind",
                address: owner.data.bytes, length: owner.data.length, owner: owner))
        }
        XCTAssertNotNil(observed)
        XCTAssertEqual(try endpoint.call("resource", key), Data("3".utf8))
        try endpoint.bindBytes("blob", Data([0, 100]))
        XCTAssertNil(observed)
        XCTAssertEqual(try endpoint.call("resource", key), Data("2".utf8))
        try endpoint.unbind("blob")
        XCTAssertThrowsError(try endpoint.call("resource", key))
        try endpoint.bindBytes("blob", Data())
        XCTAssertEqual(try endpoint.call("resource", key), Data("0".utf8))
        try endpoint.close()
        XCTAssertThrowsError(try endpoint.bindBytes("blob", Data()))
    }

    func testBorrowedServices() throws {
        let bytes = Data([0, 255, 34])
        let echo = Data([23, 0, 42, 255])
        let endpoint = try StreamingEndpoint("bridge") { method, input in
            XCTAssertEqual(try StreamingEndpoint.viewBytes("payload"), input)
            XCTAssertThrowsError(try StreamingEndpoint.withUnsafeNativeView("payload", kind: "unknown") { _, _ in
                XCTFail("unexpected capability")
            })
            try StreamingEndpoint.withUnsafeNativeView("payload", kind: "bytes") { address, length in
                XCTAssertEqual(length, input.count)
                if length > 0 { XCTAssertEqual(Data(bytes: address!, count: length), input) }
            }
            if method == "borrow" {
                XCTAssertThrowsError(try StreamingEndpoint.service("echo", echo))
                return input
            }
            XCTAssertEqual(method, "scoped")
            XCTAssertThrowsError(try StreamingEndpoint.service("missing", echo))
            XCTAssertEqual(try StreamingEndpoint.service("echo", echo), echo)
            if input.isEmpty { throw StreamingError(code: 2, message: "failed callback") }
            return input
        }
        XCTAssertEqual(try endpoint.call("borrow", bytes), bytes)
        XCTAssertThrowsError(try endpoint.call("scoped")) {
            XCTAssertEqual($0 as? StreamingError, StreamingError(code: 2, message: "failed callback"))
        }
        XCTAssertThrowsError(try StreamingEndpoint.service("echo", echo))
        XCTAssertThrowsError(try StreamingEndpoint.viewBytes("payload"))
        XCTAssertEqual(try endpoint.call("scoped", bytes), bytes)
        XCTAssertThrowsError(try StreamingEndpoint.service("echo", echo))
        XCTAssertThrowsError(try StreamingEndpoint.viewBytes("payload"))
        try endpoint.close()
    }

    func testRuntimeCapacity() throws {
        let tokens = try (0..<66).map { _ in
            try StreamingEndpoint.withEndpoint("bridge") { try $0.share("runtime") }
        }
        XCTAssertThrowsError(try StreamingEndpoint("bridge", services: tokens))
        try StreamingEndpoint.withEndpoint("bridge", services: Array(tokens.prefix(65))) { full in
            XCTAssertEqual(try full.call("echo", Data([42])), Data([42]))
        }
    }

    func testSharingAcrossThreads() throws {
        let original = Data([0, 255, 42])
        let updated = Data([8, 0, 99])
        let source = try StreamingEndpoint("bridge")
        XCTAssertThrowsError(try source.share("unknown"))
        _ = try source.call("set", original)
        let shared = try source.share("store")
        XCTAssertThrowsError(try StreamingEndpoint("bridge", services: [shared, shared]))
        try StreamingEndpoint.withEndpoint("bridge") { empty in
            XCTAssertEqual(try empty.call("get"), Data())
        }
        let ready = expectation(description: "opened on another thread")
        Thread.detachNewThread {
            defer { ready.fulfill() }
            do {
                try StreamingEndpoint.withEndpoint("bridge", services: [shared]) { endpoint in
                    XCTAssertEqual(try endpoint.call("get"), original)
                    _ = try endpoint.call("set", updated)
                }
            } catch { XCTFail("shared open failed: \(error)") }
        }
        wait(for: [ready], timeout: 10)
        XCTAssertEqual(try source.call("get"), updated)
        try source.close()
        try StreamingEndpoint.withEndpoint("bridge", services: [shared]) { endpoint in
            XCTAssertEqual(try endpoint.call("get"), updated)
        }
        let survivor = try StreamingEndpoint("bridge", services: [
            try StreamingEndpoint.withEndpoint("bridge") { ephemeral in
                _ = try ephemeral.call("set", original)
                return try ephemeral.share("store")
            }
        ])
        XCTAssertEqual(try survivor.call("get"), original)
        try survivor.close()
    }

    func testPresentation() throws {
        typealias Status = StreamingPresentation
        var saved: StreamingPresentNext?
        var submitted = 0
        let code = Status.present(hook: { next in
            saved = next
            XCTAssertEqual(next(), -45)
            XCTAssertEqual(next(), Status.used)
            return Status.accepted
        }, downstream: {
            submitted += 1
            return -45
        })
        XCTAssertEqual(code, Status.accepted)
        XCTAssertEqual(submitted, 1)
        XCTAssertEqual(saved?(), Status.invalid)
        XCTAssertEqual(Status.present(hook: { _ in Status.skipped },
                                      downstream: { XCTFail(); return 1 }), Status.skipped)
        XCTAssertEqual(Status.present(hook: { $0() }, downstream: { 22 }), Status.invalid)
        struct Failure: Error {}
        XCTAssertEqual(Status.present(hook: { next in saved = next; throw Failure() },
                                      downstream: { XCTFail(); return 1 }), Status.failed)
        XCTAssertEqual(saved?(), Status.invalid)
        XCTAssertEqual(Status.present(hook: { $0() }, downstream: { throw Failure() }), Status.failed)
    }
}
