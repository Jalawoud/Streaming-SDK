// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "SessionTool",
    platforms: [.macOS(.v12)],
    dependencies: [.package(name: "StreamingPortable", path: "../..")],
    targets: [
        .executableTarget(
            name: "SessionTool",
            dependencies: [.product(name: "StreamingPortable", package: "StreamingPortable")]
        )
    ]
)
