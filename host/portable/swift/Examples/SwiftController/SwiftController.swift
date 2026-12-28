import Foundation
import StreamingPortable

// This state belongs to a single registration, even when one image is loaded twice.
private final class Controller: @unchecked Sendable {
    private let lock = NSLock()
    private var phase: UInt8 = 0

    func plugin() -> Plugin {
        Plugin(
            prepare: { _, _ in
                Reply(StreamPlan(rumblePercent: 50, stickDeadzone: 4096, invertRightY: true))
            },
            onEvent: { [self] event, _ in
                lock.lock()
                defer { lock.unlock() }
                phase = UInt8(event.phase.rawValue)
                return .fulfilled
            },
            invoke: { [self] request in
                guard request.interfaceID == "example.session", request.major == 1,
                      request.operation == "phase" else {
                    throw StreamingError(.unsupported, reason: "Expected the session phase operation",
                                         effect: "No session data was returned")
                }
                guard request.data.isEmpty else {
                    throw StreamingError(.invalid, reason: "A phase query requires an empty request",
                                         effect: "No phase was returned")
                }
                lock.lock()
                defer { lock.unlock() }
                return Reply(Data([phase]))
            })
    }
}

@_cdecl("streaming_plugin_v1")
public func makePlugin(
    abi: UInt32, size: Int, table: UnsafeMutablePointer<Plugin.Table>?
) -> Int32 {
    Plugin.export(abi: abi, size: size, into: table) { Controller().plugin() }
}
