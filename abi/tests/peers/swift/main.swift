import Foundation
import Streaming
import PeerFixture

func read(_ name: String) throws -> Data {
    try Data(contentsOf: URL(fileURLWithPath: name))
}

let writer = NSLock()

func record(_ method: String, _ data: Data) {
    writer.lock()
    defer { writer.unlock() }
    FileHandle.standardOutput.write(Data("\(method) \(data.count)\n".utf8) + data)
}

final class Replay: @unchecked Sendable {
    private let lock = NSLock()
    private var sequence = 0

    private func next() -> Int {
        lock.lock()
        defer { lock.unlock() }
        let index = sequence
        sequence += 1
        return index
    }

    func invoke(_ method: String, _ data: Data) throws -> Data {
        record(method, data)
        let reply = try read("reply\(next())")
        if method == "hooks.enter.wrap" {
            record("hooks.next", try StreamingEndpoint.service("hooks.next", data))
        } else if method == "portable.prepare" {
            let query = try read("portable-service")
            if !query.isEmpty {
                record("portable.invoke", try StreamingEndpoint.service("portable.invoke", query))
            }
        }
        return reply
    }
}

let replay = Replay()
let peer: StreamingPeer = { try replay.invoke($0, $1) }
let waitMethod = ProcessInfo.processInfo.environment["STREAMING_TEST_WAIT_METHOD"]
let noPeer = ProcessInfo.processInfo.environment["STREAMING_TEST_NO_PEER"] != nil
try StreamingEndpoint.withEndpoint(CommandLine.arguments[1], config: read("config"),
                                   peer: noPeer ? nil : peer) { endpoint in
    var slotIndex = 0
    while let slot = peer_slot(slotIndex)?.pointee {
        try endpoint.unsafeBindNative(String(cString: slot.name), kind: String(cString: slot.kind),
                                      address: slot.address, length: slot.length, owner: replay)
        slotIndex += 1
    }
    let control = ProcessInfo.processInfo.environment["STREAMING_TEST_CONTROL_METHOD"]
    var ticket = Data(#"{"cancellation":true}"#.utf8)
    let interactive = ProcessInfo.processInfo.environment["STREAMING_TEST_INTERACTIVE"] != nil
    var next = 0
    while interactive || next < CommandLine.arguments.count - 2 {
        let index: Int
        if interactive {
            record("@ready", Data())
            guard let byte = FileHandle.standardInput.readData(ofLength: 1).first else { break }
            index = Int(byte)
        } else {
            index = next
            next += 1
        }
        let method = CommandLine.arguments[index + 2]
        do {
            let input = try read("request\(index)")
            if method.hasPrefix("@share.") {
                _ = try endpoint.share(String(method.dropFirst("@share.".count)))
                record(method, Data())
                continue
            }
            if method == control {
                try StreamingEndpoint.withEndpoint(CommandLine.arguments[1], config: ticket) {
                    record(method, try $0.call(method, input))
                }
                continue
            }
            var result = try endpoint.call(method, input)
            if method == "prepare_launch" { ticket = result }
            while result.isEmpty && method == waitMethod {
                Thread.sleep(forTimeInterval: 0.001)
                result = try endpoint.call(method, input)
            }
            record(method, result)
        } catch let failure as StreamingError {
            record(method, Data(failure.message.utf8))
            record("!error", Data(String(failure.code).utf8))
        }
    }
}
