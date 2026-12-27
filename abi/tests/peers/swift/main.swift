import Foundation
import Streaming

func read(_ name: String) throws -> Data {
    try Data(contentsOf: URL(fileURLWithPath: name))
}

func record(_ method: String, _ data: Data) {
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
        }
        return reply
    }
}

let replay = Replay()
try StreamingEndpoint.withEndpoint(CommandLine.arguments[1], config: read("config"),
                                   peer: { try replay.invoke($0, $1) }) { endpoint in
    for (index, method) in CommandLine.arguments.dropFirst(2).enumerated() {
        record(method, try endpoint.call(method, read("request\(index)")))
    }
}
