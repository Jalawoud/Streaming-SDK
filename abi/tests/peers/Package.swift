// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "PeersSwift",
    dependencies: [.package(path: "../../bindings/apple")],
    targets: [
        .executableTarget(
            name: "PeersSwift",
            dependencies: [.product(name: "Streaming", package: "apple")],
            path: "swift"
        )
    ]
)
