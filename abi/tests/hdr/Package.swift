// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "HdrSwift",
    dependencies: [.package(path: "../../bindings/apple")],
    targets: [
        .executableTarget(
            name: "HdrSwift",
            dependencies: [.product(name: "Streaming", package: "apple")],
            path: "swift"
        )
    ]
)
