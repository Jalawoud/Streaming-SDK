import CStreamingPortable
import Foundation
import StreamingPortable
import XCTest

private final class Record<T: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var storage: [T] = []

    func add(_ value: T) {
        lock.lock()
        defer { lock.unlock() }
        storage.append(value)
    }

    var values: [T] {
        lock.lock()
        defer { lock.unlock() }
        return storage
    }
}

private let sample = StreamInfo(
    sessionID: 0x8123456789abcdef, generation: .max, appID: .max,
    width: 3840, height: 2160, fps: 120, bitrateBps: 5_000_000_000,
    codec: .hevc, bitDepth: .ten, chroma: .yuv444, audioDurationMS: 5,
    resuming: true, hdrRequested: true, audio: true, controller: true, hapticsPCM: true)
private let phaseQuery = Request("example.session", major: 1, operation: "phase")
private let fallback = Outcome.fallback(
    reason: "The requested profile is unavailable", effect: "Use the default profile", auditID: .max)
private let denial = StreamingError(
    .denied, reason: "No permission was granted", effect: "No profile was read", auditID: .max)
private enum LocalError: Error { case diagnosticDropped, confidentialData }

private func expectError<T>(
    _ code: StreamingError.Code, _ expression: @autoclosure () throws -> T,
    file: StaticString = #filePath, line: UInt = #line
) {
    XCTAssertThrowsError(try expression(), file: file, line: line) {
        XCTAssertEqual(($0 as? StreamingError)?.code, code, file: file, line: line)
    }
}

final class PortableTests: XCTestCase {
    func testTypedRoundTrip() throws {
        let recorded = Record<SessionEvent>()
        let id = String(repeating: "x", count: 128)
        let plan = StreamPlan(
            preferEncoder: id + "/" + id, rumblePercent: 0, hapticsPercent: 100,
            stickDeadzone: 32767, invertLeftY: false, invertRightY: true)
        let plugin = Plugin(
            prepare: { stream, _ in Reply(stream == sample ? plan : StreamPlan()) },
            onEvent: { event, _ in recorded.add(event); return .fulfilled })
        let host = try PluginHost(plugin: plugin)
        XCTAssertEqual(try host.prepare(sample), Reply(plan))
        var stream = sample
        stream.controller = false
        XCTAssertEqual(try host.prepare(stream), Reply(StreamPlan()))
        let events = SessionEvent.Phase.allCases.map { SessionEvent($0, stream: sample) }
        for event in events { XCTAssertEqual(try host.send(event), .fulfilled) }
        XCTAssertEqual(recorded.values, events)
        expectError(.unsupported, try host.invoke(phaseQuery))
        try host.close()
        expectError(.unavailable, try host.prepare(sample))
    }

    func testVersionedServicesAndDroppedDiagnostic() throws {
        let request = Request("example.profile", major: 2, operation: "get", data: Data([255, 0, 4]))
        let plugin = Plugin(
            prepare: { _, services in
                let result = try services(request)
                return Reply(StreamPlan(rumblePercent: result.value.first), outcome: result.outcome)
            },
            onEvent: { _, services in try services(phaseQuery).outcome })
        let warnings = Record<PluginHost.Warning>()
        let host = try PluginHost(
            plugin: plugin,
            services: { call in
                guard call == request else { throw denial }
                return Reply(Data([50]), outcome: fallback)
            },
            logger: { _, warning in
                warnings.add(warning)
                throw LocalError.diagnosticDropped
            })
        XCTAssertThrowsError(try host.send(.init(.connected, stream: sample))) {
            XCTAssertEqual($0 as? StreamingError, denial)
        }
        XCTAssertEqual(try host.prepare(sample), Reply(StreamPlan(rumblePercent: 50), outcome: fallback))
        XCTAssertEqual(warnings.values, [.failed(denial), .changed(fallback)])
        let isolated = try PluginHost(plugin: plugin)
        expectError(.unsupported, try isolated.prepare(sample))
    }

    func testBinaryLimitsAndValidationBeforeDispatch() throws {
        let seen = Record<Int>()
        let host = try PluginHost(plugin: Plugin(invoke: { request in
            seen.add(request.data.count)
            return Reply(request.data)
        }))
        func echo(_ data: Data) -> Request { Request("echo", major: .max, operation: "copy", data: data) }
        let bytes = Data(repeating: 0xff, count: Request.maximumBytes)
        expectError(.invalid, try host.invoke(Request("x\0y", major: 1, operation: "get")))
        expectError(.invalid, try host.invoke(Request("x", major: 0, operation: "get")))
        expectError(.invalid, try host.invoke(Request("x", major: 1, operation: "get/forbidden")))
        expectError(.limit, try host.invoke(phaseQuery, capacity: -1))
        expectError(.limit, try host.invoke(phaseQuery, capacity: Request.maximumBytes + 1))
        expectError(.limit, try host.invoke(echo(bytes + Data([1]))))
        XCTAssertEqual(seen.values, [])
        expectError(.limit, try host.invoke(echo(Data([0, 1])), capacity: 1))
        XCTAssertEqual(try host.invoke(echo(Data()), capacity: 0), Reply(Data()))
        XCTAssertEqual(try host.invoke(echo(bytes)), Reply(bytes))
        XCTAssertEqual(seen.values, [2, 0, bytes.count])
    }

    func testInvalidPlansAndSwiftErrorsRecover() throws {
        let changed = Outcome.degraded(
            reason: "É" + String(repeating: "a", count: 253), effect: "The host retains settings",
            auditID: 0)
        let host = try PluginHost(plugin: Plugin(prepare: { stream, _ in
            switch stream.appID {
            case 0: return Reply(StreamPlan(rumblePercent: 101))
            case 1: return Reply(StreamPlan(preferEncoder: "nvidia\0suffix"))
            case 2: return Reply(StreamPlan(preferEncoder: String(repeating: "a", count: 258)))
            case 3: return Reply(StreamPlan(), outcome: .fallback(reason: "", effect: "No change"))
            case 4: return Reply(StreamPlan(), outcome: .degraded(reason: "No\nprofile", effect: "Idle"))
            case 5: throw StreamingError(.denied, reason: "Missing grant", effect: "")
            case 6: throw LocalError.confidentialData
            case 7: return Reply(StreamPlan(), outcome: .fallback(reason: "", effect: "", auditID: 76))
            case 8: return Reply(StreamPlan(preferEncoder: "x\0y"), outcome: fallback)
            default: return Reply(StreamPlan(), outcome: changed)
            }
        }))
        var stream = sample
        for id in 0...5 {
            stream.appID = UInt32(id)
            expectError(.contract, try host.prepare(stream))
        }
        stream.appID = 6
        XCTAssertThrowsError(try host.prepare(stream)) {
            XCTAssertEqual(($0 as? StreamingError)?.code, .failed)
            XCTAssertFalse(String(describing: $0).contains("confidentialData"))
        }
        for (id, receipt) in [(UInt32(7), UInt64(76)), (8, UInt64.max)] {
            stream.appID = id
            XCTAssertThrowsError(try host.prepare(stream)) {
                XCTAssertEqual(($0 as? StreamingError)?.code, .contract)
                XCTAssertEqual(($0 as? StreamingError)?.auditID, receipt)
            }
        }
        XCTAssertEqual(try host.prepare(sample), Reply(StreamPlan(), outcome: changed))
    }

    func testCleanupAndRollback() throws {
        let releases = Record<Bool>()
        let warnings = Record<PluginHost.Operation>()
        let cleanup: Plugin.Cleanup = { releases.add(true); throw LocalError.confidentialData }
        let logger: PluginHost.Logger = { operation, _ in warnings.add(operation) }
        expectError(.invalid, try PluginHost(plugin: Plugin(cleanup: cleanup), logger: logger))
        XCTAssertEqual(releases.values.count, 1)
        let host = try PluginHost(plugin: Plugin(prepare: { _, _ in Reply(StreamPlan(stickDeadzone: 9)) },
                                           cleanup: cleanup), logger: logger)
        let plan = try host.prepare(sample)
        expectError(.failed, try host.close())
        XCTAssertEqual(try host.close(), .fulfilled)
        XCTAssertEqual(plan.value.stickDeadzone, 9)
        XCTAssertEqual(releases.values.count, 2)
        do {
            let implicit = try PluginHost(
                plugin: Plugin(invoke: { _ in Reply(Data()) }, cleanup: cleanup), logger: logger)
            _ = try implicit.invoke(phaseQuery)
        }
        XCTAssertEqual(releases.values.count, 3)
        XCTAssertEqual(warnings.values, [.cleanup, .attach, .cleanup, .cleanup])
    }

    func testCloseCannotRaceTheCallback() throws {
        let entered = DispatchSemaphore(value: 0)
        let resume = DispatchSemaphore(value: 0)
        let done = DispatchSemaphore(value: 0)
        let result = Record<Outcome>()
        let host = try PluginHost(plugin: Plugin(onEvent: { _, _ in
            entered.signal()
            guard resume.wait(timeout: .now() + 5) == .success else { throw LocalError.diagnosticDropped }
            return .fulfilled
        }))
        DispatchQueue.global().async {
            defer { done.signal() }
            if let value = try? host.send(.init(.activated, stream: sample)) { result.add(value) }
        }
        XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
        expectError(.busy, try host.close())
        expectError(.busy, try host.send(.init(.connected, stream: sample)))
        resume.signal()
        XCTAssertEqual(done.wait(timeout: .now() + 5), .success)
        XCTAssertEqual(result.values, [.fulfilled])
        try host.close()
    }

    func testFactoryNegotiation() throws {
        var table = Plugin.Table()
        table.abi_version = 77
        let size = MemoryLayout<Plugin.Table>.size
        var calls = 0
        func make() -> Plugin { calls += 1; return Plugin(invoke: { _ in Reply(Data()) }) }
        XCTAssertEqual(Plugin.export(abi: 2, size: size, into: &table, make: make), VS_INCOMPATIBLE)
        XCTAssertEqual(Plugin.export(abi: 1, size: size - 1, into: &table, make: make), VS_INCOMPATIBLE)
        XCTAssertEqual(Plugin.export(abi: 1, size: size, into: nil, make: make), VS_INVALID)
        XCTAssertEqual(Plugin.export(abi: 1, size: size, into: &table) { throw denial }, VS_DENIED)
        XCTAssertEqual(calls, 0)
        XCTAssertEqual(table.abi_version, 77)
        expectError(.invalid, try PluginHost(absolutePath: "relative"))
        expectError(.invalid, try PluginHost(absolutePath: "/plugin\0suffix"))
    }

    func testDynamicCPlugin() throws { try verifyLibrary("STREAMING_TEST_C_PLUGIN") }
    func testDynamicSwiftPlugin() throws { try verifyLibrary("STREAMING_TEST_SWIFT_PLUGIN") }

    private func verifyLibrary(_ variable: String) throws {
        guard let path = ProcessInfo.processInfo.environment[variable] else {
            throw XCTSkip("Use swift/test.sh to build the dynamic fixtures")
        }
        let host = try PluginHost(absolutePath: path)
        let other = try PluginHost(absolutePath: path)
        let expected = StreamPlan(rumblePercent: 50, stickDeadzone: 4096, invertRightY: true)
        XCTAssertEqual(try host.prepare(sample), Reply(expected))
        for phase in SessionEvent.Phase.allCases {
            try host.send(.init(phase, stream: sample))
            XCTAssertEqual(try host.invoke(phaseQuery, capacity: 1).value, Data([UInt8(phase.rawValue)]))
        }
        expectError(.unsupported, try host.invoke(Request("example.session", major: 2, operation: "phase")))
        expectError(.limit, try host.invoke(phaseQuery, capacity: 0))
        XCTAssertEqual(try other.invoke(phaseQuery, capacity: 1).value, Data([0]))
        try host.close()
        try other.close()
    }
}

extension PortableTests {
    func testZeroCopyMediaAndInvalidInput() throws {
        let addresses = Record<UInt>()
        let values = Record<UInt8>()
        let infos = Record<MediaInfo>()
        let host = try PluginHost(plugin: Plugin(observe: { stream, info, visit in
            guard stream == sample else { throw denial }
            infos.add(info)
            try visit { plane in
                if let address = plane.bytes.baseAddress {
                    addresses.add(UInt(bitPattern: address))
                    values.add(plane.bytes[0])
                }
            }
            return .fulfilled
        }))
        XCTAssertEqual(host.capabilities, [.observe])
        let raw = MediaInfo(.raw(width: 4, height: 2, format: .nv12), sequence: 91, timestampNS: .max)
        let coded = MediaInfo(.codedVideo(codec: .av1, keyframe: true, afterInvalidation: true),
                              sequence: .max)
        let opus = MediaInfo(.opus, sequence: 9)
        expectError(.invalid, try host.observe(raw, for: sample, planes: []))
        expectError(.invalid, try host.observe(raw, for: sample, data: Data([1]), stride: 1))
        expectError(.invalid, try host.observe(opus, for: sample, data: Data()))
        let frame = Data([7, 0, 0, 0, 1, 0, 0, 0, 241, 2, 3, 4])
        try frame.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            let y = UnsafeRawBufferPointer(rebasing: bytes[0..<8])
            let uv = UnsafeRawBufferPointer(rebasing: bytes[8..<12])
            try host.observe(raw, for: sample, planes: [
                .init(bytes: y, stride: 4), .init(bytes: uv, stride: 4),
            ])
            XCTAssertEqual(addresses.values, [UInt(bitPattern: y.baseAddress), UInt(bitPattern: uv.baseAddress)])
        }
        try host.observe(coded, for: sample, data: Data([8, 255]))
        try host.observe(opus, for: sample, data: Data([9]))
        XCTAssertEqual(values.values, [7, 241, 8, 9])
        XCTAssertEqual(infos.values, [raw, coded, opus])
    }

    func testBorrowedSurfaceDescriptors() throws {
        // Synthetic handles test descriptor transport only. No OS access.
        let metadata = Record<MediaInfo>()
        let descriptors = Record<[UInt64]>()
        let host = try PluginHost(plugin: Plugin(observe: { _, info, visit in
            metadata.add(info)
            try visit { plane in
                guard plane.bytes.isEmpty else { throw denial }
                descriptors.add([plane.handle, plane.offset, UInt64(plane.stride),
                                 UInt64(plane.acquireFence + 1)])
            }
            return .fulfilled
        }))
        let dma = MediaInfo(.dmaBuffer(width: 4, height: 2, fourCC: 0x3231564e, modifier: .max),
                            sequence: 9)
        let empty = UnsafeRawBufferPointer(start: nil, count: 0)
        expectError(.invalid, try host.observe(dma, for: sample, planes: [.init(bytes: empty, stride: 8)]))
        XCTAssertTrue(metadata.values.isEmpty)
        try host.observe(dma, for: sample, planes: [
            .init(handle: 21, stride: 8, acquireFence: 33),
            .init(handle: 21, offset: 16, stride: 8, acquireFence: 33),
        ])
        var expected = [dma]
        for storage in [MediaInfo.Storage.d3d11, .cvPixelBuffer, .aHardwareBuffer] {
            let frame = MediaInfo(.raw(width: 8, height: 4, format: .bgra8, storage: storage), sequence: 5)
            expected.append(frame)
            try host.observe(frame, for: sample, planes: [
                .init(handle: 456, offset: storage == .d3d11 ? 3 : 0),
            ])
        }
        XCTAssertEqual(metadata.values, expected)
        XCTAssertEqual(descriptors.values, [
            [21, 0, 8, 34], [21, 16, 8, 34], [456, 3, 0, 0], [456, 0, 0, 0], [456, 0, 0, 0],
        ])
    }
}

#if canImport(CoreVideo)
import CoreVideo

extension PortableTests {
    func testCoreVideoBufferIsShared() throws {
        var created: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 16, 8, kCVPixelFormatType_32BGRA, nil, &created),
                       kCVReturnSuccess)
        let buffer = try XCTUnwrap(created)
        let addresses = Record<UInt>()
        let received = Record<MediaInfo>()
        let plugin = Plugin(observe: Plugin.pixelBuffers { _, info, frame in
            addresses.add(UInt(bitPattern: Unmanaged.passUnretained(frame).toOpaque()))
            received.add(info)
            return .fulfilled
        })
        let host = try PluginHost(plugin: plugin)
        expectError(.unsupported, try host.observe(.init(.opus, sequence: 1), for: sample, data: Data([0])))
        try host.observe(buffer, for: sample, sequence: 7)
        XCTAssertEqual(addresses.values, [UInt(bitPattern: Unmanaged.passUnretained(buffer).toOpaque())])
        let raw = MediaInfo.Kind.raw(width: 16, height: 8, format: .bgra8, storage: .cvPixelBuffer)
        XCTAssertEqual(received.values, [MediaInfo(raw, sequence: 7)])
    }
}
#endif

extension PortableTests {
    func testEarlierSessionPrefixAndObserverRollback() throws {
        let prefix = try XCTUnwrap(MemoryLayout<Plugin.Table>.offset(of: \.observe))
        var table = Plugin.Table()
        table.observe = { _, _, _, _ in VS_FAILED }
        let released = Record<Bool>()
        let plugin = Plugin(
            invoke: { _ in Reply(Data()) },
            cleanup: { released.add(true); return .fulfilled })
        for size in [prefix - 1, prefix + 1] {
            XCTAssertEqual(Plugin.export(abi: 1, size: size, into: &table) { plugin }, VS_INCOMPATIBLE)
            XCTAssertEqual(table.struct_size, 0)
        }
        XCTAssertEqual(Plugin.export(abi: 1, size: prefix, into: &table) {
            Plugin(observe: { _, _, _ in .fulfilled }, cleanup: {
                released.add(false)
                throw LocalError.diagnosticDropped
            })
        }, VS_INCOMPATIBLE)
        XCTAssertEqual(released.values, [false])
        XCTAssertEqual(table.struct_size, 0)
        XCTAssertEqual(Plugin.export(abi: 1, size: prefix, into: &table) { plugin }, VS_OK)
        XCTAssertEqual(table.struct_size, UInt32(prefix))
        XCTAssertNotNil(table.observe, "The factory wrote beyond the earlier ABI prefix")
        var handle: OpaquePointer?
        XCTAssertEqual(vs_attach(&table, &handle), VS_OK)
        XCTAssertEqual(vs_capabilities(handle), UInt32(VS_CAP_INVOKE))
        XCTAssertEqual(vs_close(handle, nil), VS_OK)
        XCTAssertEqual(released.values, [false, true])
    }

    func testAsyncMethodsAndCancellation() async throws {
        let records = Record<Bool>()
        let plugin = Plugin(
            prepare: { _, _ in Reply(StreamPlan(stickDeadzone: 513)) },
            onEvent: { _, _ in records.add(true); return .fulfilled },
            invoke: { _ in Reply(Data([1])) },
            cleanup: { records.add(false); return .fulfilled })
        let host = try PluginHost(plugin: plugin)
        let plan = try await host.prepare(sample)
        XCTAssertEqual(plan.value.stickDeadzone, 513)
        try await host.send(.init(.connected, stream: sample))
        let reply = try await host.invoke(phaseQuery)
        XCTAssertEqual(reply.value, Data([1]))
        let cancelled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            do {
                try await host.send(.init(.ended, stream: sample))
                XCTFail("A cancelled call was dispatched")
            } catch is CancellationError {}
            try await host.close()
        }
        try await cancelled.value
        XCTAssertEqual(records.values, [true, false])
    }
}

extension PortableTests {
    func testDynamicMediaObserver() throws {
        guard let path = ProcessInfo.processInfo.environment["STREAMING_TEST_MEDIA_PLUGIN"] else {
            throw XCTSkip("Use swift/test.sh to build the media fixture")
        }
        let host = try PluginHost(absolutePath: path)
        XCTAssertEqual(host.capabilities, [.observe, .invoke])
        let packet = Data([2, 4, 8, 16])
        let observation = try host.observe(.init(.opus, sequence: 1), for: sample, data: packet)
        guard case .degraded(_, _, let auditID) = observation else {
            return XCTFail("The first sample must carry the observer's warning")
        }
        XCTAssertEqual(auditID, 1003)
        expectError(.invalid, try host.observe(.init(.opus, sequence: 2), for: sample, data: Data()))
        let raw = MediaInfo(.raw(width: 1, height: 1, format: .rgba8), sequence: 3)
        XCTAssertEqual(try host.observe(raw, for: sample, data: packet, stride: 4), .fulfilled)
        let count = Request("example.media", major: 1, operation: "count")
        XCTAssertEqual(try host.invoke(count, capacity: 8).value, Data([2, 0, 0, 0, 0, 0, 0, 0]))
        XCTAssertEqual(packet, Data([2, 4, 8, 16]))
        try host.close()
    }
}

private let factoryReleases = Record<Bool>()
private let oversized: vs_entry_fn = { abi, size, table in
    guard let table else { return VS_INVALID }
    table.pointee.abi_version = abi
    table.pointee.struct_size = UInt32(size + 1)
    table.pointee.event = { _, _, _, _, result in
        result?.pointee.action = UInt32(VS_FULFILLED)
        return VS_OK
    }
    table.pointee.destroy = { _, result in
        factoryReleases.add(true)
        result?.pointee.action = UInt32(VS_FAILURE)
        result?.pointee.has_audit_id = 1
        result?.pointee.audit_id = 8702
        result?.pointee.reason.0 = 82
        result?.pointee.effect.0 = 69
        return VS_FAILED
    }
    return VS_OK
}

extension PortableTests {
    func testStaticAndDynamicFactoryRollback() throws {
        let operations = Record<PluginHost.Operation>()
        let failures = Record<StreamingError>()
        let logger: PluginHost.Logger = { operation, warning in
            operations.add(operation)
            if case let .failed(error) = warning { failures.add(error) }
            throw LocalError.diagnosticDropped
        }
        let before = factoryReleases.values.count
        expectError(.incompatible, try PluginHost(factory: oversized, logger: logger))
        XCTAssertEqual(factoryReleases.values.count, before + 1)
        XCTAssertEqual(operations.values, [.cleanup, .attach])
        XCTAssertEqual(failures.values.map(\.auditID), [8702, nil])

        guard let path = ProcessInfo.processInfo.environment["STREAMING_TEST_REJECTED_PLUGIN"] else {
            throw XCTSkip("Use swift/test.sh to build the rejected factory fixture")
        }
        expectError(.incompatible, try PluginHost(absolutePath: path, logger: logger))
        XCTAssertEqual(operations.values, [.cleanup, .attach, .cleanup, .attach])
        XCTAssertEqual(failures.values.map(\.code), [.failed, .incompatible, .failed, .incompatible])
        XCTAssertEqual(failures.values.map(\.auditID), [8702, nil, 8702, nil])
    }

    func testLoggerCannotRecursivelyReportTheSameClosedHost() throws {
        final class Reference: @unchecked Sendable { weak var host: PluginHost? }
        let reference = Reference()
        let warnings = Record<PluginHost.Operation>()
        let host = try PluginHost(plugin: Plugin(invoke: { _ in Reply(Data()) }), logger: { operation, _ in
            warnings.add(operation)
            if warnings.values.count == 1 { _ = try reference.host?.prepare(sample) }
        })
        reference.host = host
        try host.close()
        expectError(.unavailable, try host.invoke(phaseQuery))
        XCTAssertEqual(warnings.values, [.invoke])
        expectError(.unavailable, try host.prepare(sample))
        XCTAssertEqual(warnings.values, [.invoke, .prepare])
    }

    func testMalformedBorrowedServicesKeepReceipts() throws {
        var table = Plugin.Table()
        XCTAssertEqual(Plugin.export(abi: 1, size: MemoryLayout<Plugin.Table>.size, into: &table) {
            Plugin(prepare: { stream, service in
                let reply = try service(Request("example", major: stream.appID, operation: "read"))
                return Reply(StreamPlan(), outcome: reply.outcome)
            })
        }, VS_OK)
        defer {
            var cleanup = vs_outcome()
            XCTAssertEqual(table.destroy?(table.context, &cleanup), VS_OK)
        }
        var services = vs_services()
        services.invoke = { _, input, _, capacity, count, result in
            guard let result, let input else { return VS_INVALID }
            result.pointee.action = UInt32(VS_FALLBACK)
            result.pointee.has_audit_id = 1
            result.pointee.audit_id = 8703
            result.pointee.reason.0 = 82
            result.pointee.effect.0 = 69
            count?.pointee = 0
            switch input.pointee.major {
            case 1: result.pointee.reason.0 = CChar(bitPattern: 255)
            case 2: result.pointee.action = UInt32(VS_FAILURE)
            case 3: count?.pointee = capacity + 1
            default: break
            }
            return VS_OK
        }
        var stream = vs_stream()
        stream.codec = UInt32(VS_H264)
        stream.bit_depth = 8
        stream.chroma = 420
        for id: UInt32 in 1...4 {
            stream.app_id = id
            var plan = vs_plan()
            var outcome = vs_outcome()
            let status = table.prepare?(table.context, &services, &stream, &plan, &outcome)
            XCTAssertEqual(status, id == 4 ? VS_OK : VS_CONTRACT)
            XCTAssertEqual(outcome.has_audit_id, 1)
            XCTAssertEqual(outcome.audit_id, 8703)
        }
    }
}
