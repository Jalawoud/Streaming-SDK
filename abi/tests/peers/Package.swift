// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "PeersSwift",
    dependencies: [.package(path: "../../bindings/apple")],
    targets: [
        .systemLibrary(name: "PeerFixture", path: "fixture"),
        .executableTarget(
            name: "PeersSwift",
            dependencies: ["PeerFixture", .product(name: "Streaming", package: "apple")],
            path: "swift"
        )
    ]
)
