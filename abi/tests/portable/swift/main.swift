import Foundation
import Streaming

func request(_ name: String) throws -> Data {
    try Data(contentsOf: URL(fileURLWithPath: name))
}

try StreamingEndpoint.withEndpoint("portable", config: request("config")) { endpoint in
    let path = NSData(data: Data(CommandLine.arguments[1].utf8))
    try endpoint.unsafeBindNative("module", kind: "portable.library", address: path.bytes,
                                  length: path.length, owner: path)
    for method in CommandLine.arguments.dropFirst(2) {
        let reply = try endpoint.call(method, request(method))
        FileHandle.standardOutput.write(reply)
        if method == "load" { try endpoint.unbind("module") }
    }
}
