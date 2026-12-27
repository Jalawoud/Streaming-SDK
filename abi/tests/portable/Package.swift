// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "PortableSwift",
    dependencies: [.package(path: "../../bindings/apple")],
    targets: [
        .executableTarget(
            name: "PortableSwift",
            dependencies: [.product(name: "Streaming", package: "apple")],
            path: "swift"
        )
    ]
)
