import Foundation
import Streaming

let endpoint = try StreamingEndpoint("hdr") { method, _ in
    switch method {
    case "hdr.authorize":
        try StreamingEndpoint.withUnsafeNativeView("context", kind: "cuda.context") { address, length in
            precondition(address != nil && length == 0)
        }
    case "hdr.produce":
        // Only run.sh's isolated fixture supplies CPU storage for this view.
        try StreamingEndpoint.withUnsafeNativeView("image", kind: "cuda.rgba8") { address, length in
            precondition(length == 1144)
            UnsafeMutableRawPointer(mutating: address!).storeBytes(of: UInt8(0x34), as: UInt8.self)
        }
    case "hdr.output":
        try StreamingEndpoint.withUnsafeNativeView("image", kind: "cuda.rgb10a2") { address, length in
            precondition(length == 1144)
            FileHandle.standardOutput.write(Data(bytes: address!, count: 1))
        }
    default:
        fatalError("Unexpected HDR callback")
    }
    return Data("true".utf8)
}

final class Owner {
    let data = NSData(data: Data([1]))
}

weak var alive: Owner?
do {
    let context = Owner()
    let frame = Owner()
    alive = context
    try endpoint.unsafeBindNative("gpu", kind: "cuda.context", address: context.data.bytes,
                                  length: 0, owner: context)
    try endpoint.unsafeBindNative("work", kind: "cuda.frame", address: frame.data.bytes,
                                  length: 0, owner: frame)
}

let request = try Data(contentsOf: URL(fileURLWithPath: "private.json"))
let start = try endpoint.call("open_in_current_context", request)
precondition(String(decoding: start, as: UTF8.self).contains(#""packed":false"#))
try endpoint.unbind("gpu")
precondition(alive != nil)
let frame = try Data(contentsOf: URL(fileURLWithPath: "frame.json"))
let reply = try endpoint.call("process", frame)
precondition(String(decoding: reply, as: UTF8.self) == #"{"Ok":{"pending":false}}"#)
try endpoint.close()
precondition(alive == nil)
