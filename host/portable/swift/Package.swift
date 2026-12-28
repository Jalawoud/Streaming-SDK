// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "StreamingPortable",
    platforms: [.macOS(.v12)],
    products: [
        .library(name: "StreamingPortable", targets: ["StreamingPortable"]),
        .library(name: "SwiftController", type: .dynamic, targets: ["SwiftController"]),
    ],
    targets: [
        .systemLibrary(name: "CStreamingPortable"),
        .target(name: "StreamingPortable", dependencies: ["CStreamingPortable"]),
        .target(name: "SwiftController", dependencies: ["StreamingPortable"], path: "Examples/SwiftController"),
        .testTarget(name: "StreamingPortableTests", dependencies: ["StreamingPortable", "CStreamingPortable"]),
    ]
)
