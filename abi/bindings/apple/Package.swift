// swift-tools-version: 5.9
import PackageDescription

var products: [Product] = [.library(name: "Streaming", targets: ["Streaming"])]
var targets: [Target] = [
    .systemLibrary(name: "CStreaming"),
    .target(name: "Streaming", dependencies: ["CStreaming"]),
    .testTarget(name: "StreamingTests", dependencies: ["Streaming"]),
]
#if os(macOS)
products.append(.library(name: "StreamingObjC", targets: ["StreamingObjC"]))
targets.append(.target(name: "StreamingObjC", dependencies: ["CStreaming"],
                       linkerSettings: [.linkedLibrary("streaming_abi"), .linkedFramework("Foundation")]))
#endif
let package = Package(name: "Streaming", platforms: [.macOS(.v12)],
                      products: products, targets: targets)
