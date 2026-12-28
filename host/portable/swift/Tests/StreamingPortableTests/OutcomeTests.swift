import CStreamingPortable
import Foundation
import StreamingPortable
import XCTest

// A raw static provider can omit a disposition or contradict its status.
// The public Swift Outcome enum deliberately makes both cases unrepresentable.
private let scenarios: vs_entry_fn = { abi, size, table in
    guard abi == VS_ABI_VERSION, size >= MemoryLayout<vs_plugin>.size, let table else {
        return VS_INCOMPATIBLE
    }
    table.pointee.abi_version = abi
    table.pointee.struct_size = UInt32(MemoryLayout<vs_plugin>.size)
    table.pointee.prepare = { _, _, stream, plan, outcome in
        guard let stream, let plan, let outcome else { return VS_INVALID }
        switch stream.pointee.generation {
        case 0, 7: // Fulfillment and recovery.
            plan.pointee.fields = UInt32(VS_STICK_DEADZONE)
            plan.pointee.stick_deadzone = 12
            outcome.pointee.action = UInt32(VS_FULFILLED)
        case 1: // Idle.
            outcome.pointee.action = UInt32(VS_FULFILLED)
        case 2, 3: // Explained fallback or ordinary failure.
            outcome.pointee.reason.0 = 82
            outcome.pointee.effect.0 = 69
            outcome.pointee.has_audit_id = 1
            outcome.pointee.audit_id = .max
            if stream.pointee.generation == 3 {
                outcome.pointee.action = UInt32(VS_FAILURE)
                return VS_FAILED
            }
            outcome.pointee.action = UInt32(VS_FALLBACK)
        case 4: break // Unanswered.
        case 5: outcome.pointee.action = UInt32(VS_FALLBACK) // Missing explanation.
        default: // Failure with a success status.
            outcome.pointee.action = UInt32(VS_FAILURE)
            outcome.pointee.reason.0 = 82
            outcome.pointee.effect.0 = 69
        }
        return VS_OK
    }
    return VS_OK
}

final class OutcomeTests: XCTestCase {
    // Drive the SDK's src/outcome/contract.rs sequence through the Swift host.
    func testDispositionContractAndRecovery() throws {
        let host = try PluginHost(factory: scenarios)
        var stream = StreamInfo(
            sessionID: 1, generation: 0, appID: 1, width: 1200, height: 800, fps: 60,
            bitrateBps: 10_000_000)
        for generation in UInt64(0)...7 {
            stream.generation = generation
            switch generation {
            case 0, 7:
                XCTAssertEqual(try host.prepare(stream), Reply(StreamPlan(stickDeadzone: 12)))
            case 1:
                XCTAssertEqual(try host.prepare(stream), Reply(StreamPlan()))
            case 2:
                let outcome = Outcome.fallback(reason: "R", effect: "E", auditID: .max)
                XCTAssertEqual(try host.prepare(stream), Reply(StreamPlan(), outcome: outcome))
            case 3:
                XCTAssertThrowsError(try host.prepare(stream)) {
                    let error = StreamingError(.failed, reason: "R", effect: "E", auditID: .max)
                    XCTAssertEqual($0 as? StreamingError, error)
                }
            default:
                XCTAssertThrowsError(try host.prepare(stream)) {
                    XCTAssertEqual(($0 as? StreamingError)?.code, .contract)
                }
            }
        }
        try host.close()
    }
}

extension OutcomeTests {
    func testSharedCOutcomes() throws {
        guard let path = ProcessInfo.processInfo.environment["STREAMING_TEST_OUTCOMES_PLUGIN"] else {
            throw XCTSkip("Use swift/test.sh to build the shared lifecycle fixture")
        }
        let host = try PluginHost(absolutePath: path)
        var stream = StreamInfo(
            sessionID: 1, generation: .max, appID: 1, width: 1920, height: 1080,
            fps: 60, bitrateBps: 12_000_000, codec: .av1, bitDepth: .ten,
            chroma: .yuv444, resuming: true, controller: true)
        let plan = StreamPlan(preferEncoder: "fixture/test", stickDeadzone: 0, invertLeftY: false)
        for id: UInt32 in 1...8 {
            stream.appID = id
            switch id {
            case 1, 8: XCTAssertEqual(try host.prepare(stream), Reply(plan))
            case 2: XCTAssertEqual(try host.prepare(stream), Reply(StreamPlan()))
            case 3:
                let reply = try host.prepare(stream)
                XCTAssertEqual(reply.value, plan)
                guard case .fallback(_, _, 73) = reply.outcome else {
                    return XCTFail("Missing fallback receipt")
                }
            default:
                XCTAssertThrowsError(try host.prepare(stream)) {
                    let error = $0 as? StreamingError
                    XCTAssertEqual(error?.code, id == 4 ? .denied : .contract)
                    XCTAssertEqual(error?.auditID, id == 4 ? 74 : (id == 6 ? 76 : nil))
                }
            }
        }
        try host.close()
    }
}
